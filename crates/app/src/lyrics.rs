use crate::{AppWindow, LyricRow};
use music_core::{LyricLine, parse_lrc, parse_timed_lrc};
use slint::{ModelRc, VecModel};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Lyrics {
    lines: Vec<LyricLine>,
    translations: Vec<String>,
}

impl Lyrics {
    pub fn load(&mut self, ui: &AppWindow, text: &str, translation: &str) {
        self.lines = parse_timed_lrc(text);
        let translated = parse_lrc(translation);
        self.translations = self
            .lines
            .iter()
            .map(|line| {
                translated
                    .iter()
                    .min_by_key(|(time, _)| time.abs_diff(line.start_ms))
                    .filter(|(time, _)| time.abs_diff(line.start_ms) <= 500)
                    .map(|(_, text)| text.clone())
                    .unwrap_or_default()
            })
            .collect();
        ui.set_lyric_rows(ModelRc::new(VecModel::from(
            self.lines
                .iter()
                .zip(&self.translations)
                .map(|(line, translation)| LyricRow {
                    text: line.text.clone().into(),
                    translation: translation.into(),
                })
                .collect::<Vec<_>>(),
        )));
        ui.set_lyrics(
            if text.is_empty() {
                "暂无歌词"
            } else {
                text
            }
            .into(),
        );
        self.update(ui, ui.get_position() as f64, ui.get_duration() as f64);
    }

    pub fn clear(&mut self, ui: &AppWindow) {
        *self = Self::default();
        ui.set_lyric_rows(ModelRc::default());
        ui.set_lyrics("".into());
        self.update(ui, 0., 0.);
    }

    pub fn update(&self, ui: &AppWindow, position: f64, duration: f64) {
        let time = (position.max(0.) * 1000.) as u64;
        let index = self.lines.partition_point(|line| line.start_ms <= time);
        let Some(index) = index.checked_sub(1) else {
            ui.set_lyric_index(-1);
            ui.set_lyric("".into());
            ui.set_translated_lyric("".into());
            ui.set_lyric_highlighted("".into());
            ui.set_lyric_remaining("".into());
            return;
        };
        let line = &self.lines[index];
        let end = self.lines.get(index + 1).map_or_else(
            || {
                let duration = (duration.max(0.) * 1000.) as u64;
                if duration > line.start_ms {
                    duration
                } else {
                    line.start_ms.saturating_add(4000)
                }
            },
            |next| next.start_ms,
        );
        let split = highlighted_bytes(line, time, end);
        ui.set_lyric_index(index as i32);
        ui.set_lyric(line.text.as_str().into());
        ui.set_translated_lyric(self.translations[index].as_str().into());
        ui.set_lyric_highlighted(line.text[..split].into());
        ui.set_lyric_remaining(line.text[split..].into());
    }
}

fn highlighted_bytes(line: &LyricLine, time: u64, end: u64) -> usize {
    let (start_time, start_byte, end_time, end_byte) = if line.words.is_empty() {
        // Plain LRC supplies only line times. Estimate progress within that interval.
        (line.start_ms, 0, end, line.text.len())
    } else {
        let current = line.words.partition_point(|(at, _)| *at <= time);
        let Some(current) = current.checked_sub(1) else {
            return 0;
        };
        let (start, byte) = line.words[current];
        let (end, end_byte) = line
            .words
            .get(current + 1)
            .copied()
            .unwrap_or((end, line.text.len()));
        (start, byte, end, end_byte)
    };
    if time < start_time {
        return start_byte;
    }
    if end_time <= time || end_time <= start_time {
        return end_byte;
    }
    let segment = &line.text[start_byte..end_byte];
    let count = segment.graphemes(true).count();
    let sung = ((time - start_time) as u128 * count as u128 / (end_time - start_time) as u128)
        as usize
        + 1;
    segment
        .grapheme_indices(true)
        .nth(sung)
        .map_or(end_byte, |(byte, _)| start_byte + byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(line: &LyricLine, time: u64, end: u64) -> &str {
        &line.text[..highlighted_bytes(line, time, end)]
    }

    #[test]
    fn plain_lrc_progresses_by_grapheme_and_can_seek_back() {
        let line = parse_timed_lrc("[00:01]你👨‍👩‍👧‍👦e\u{301}好").remove(0);
        assert_eq!(prefix(&line, 999, 5000), "");
        assert_eq!(prefix(&line, 1000, 5000), "你");
        assert_eq!(prefix(&line, 2000, 5000), "你👨‍👩‍👧‍👦");
        assert_eq!(prefix(&line, 3000, 5000), "你👨‍👩‍👧‍👦e\u{301}");
        assert_eq!(prefix(&line, 5000, 5000), line.text);
        assert_eq!(prefix(&line, 1000, 5000), "你");
    }

    #[test]
    fn enhanced_lrc_uses_word_boundaries_and_explicit_end() {
        let line = parse_timed_lrc("[00:01]<00:02>慢慢<00:05>唱<00:06>").remove(0);
        assert_eq!(prefix(&line, 1500, 10000), "");
        assert_eq!(prefix(&line, 2000, 10000), "慢");
        assert_eq!(prefix(&line, 3500, 10000), "慢慢");
        assert_eq!(prefix(&line, 5000, 10000), "慢慢唱");
        assert_eq!(prefix(&line, 8000, 10000), "慢慢唱");
    }

    #[cfg(feature = "ui-smoke")]
    #[test]
    fn late_lyrics_pause_seek_interlude_and_track_switch_stay_in_sync() -> anyhow::Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut lyrics = Lyrics::default();
        ui.set_position(3.);
        ui.set_duration(10.);
        ui.set_playing(false);
        lyrics.load(
            &ui,
            "[00:01]春夏秋冬\n[00:05]\n[00:06]重新开始",
            "[00:01.1]Four seasons\n[00:06]Start again",
        );
        assert_eq!(ui.get_lyric_index(), 0);
        assert_eq!(ui.get_lyric_highlighted(), "春夏秋");
        assert_eq!(ui.get_lyric_remaining(), "冬");
        assert_eq!(ui.get_translated_lyric(), "Four seasons");
        lyrics.update(&ui, 5., 10.);
        assert_eq!(ui.get_lyric(), "");
        assert_eq!(ui.get_translated_lyric(), "");
        lyrics.update(&ui, 8., 10.);
        assert_eq!(ui.get_lyric_highlighted(), "重新开");
        lyrics.update(&ui, 0., 10.);
        assert_eq!(ui.get_lyric_index(), -1);
        assert_eq!(ui.get_lyric_highlighted(), "");
        lyrics.update(&ui, 3., 10.);
        assert_eq!(ui.get_lyric_highlighted(), "春夏秋");
        lyrics.clear(&ui);
        assert_eq!(ui.get_lyric_index(), -1);
        assert_eq!(ui.get_lyric_remaining(), "");
        use slint::Model;
        assert_eq!(ui.get_lyric_rows().row_count(), 0);
        lyrics.load(&ui, "没有时间戳的歌词", "");
        assert_eq!(ui.get_lyrics(), "没有时间戳的歌词");
        assert_eq!(ui.get_lyric_index(), -1);
        Ok(())
    }
}

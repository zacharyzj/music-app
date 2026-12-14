use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ABI_VERSION: u32 = 1;
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct ResourceKey {
    pub source: String,
    pub id: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub key: ResourceKey,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub section: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub search_aliases: Vec<String>,
    pub subtitle: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub video_menu: String,
    pub cover: String,
    pub duration_ms: u64,
    pub unavailable: bool,
    // Queue entries keep their favorite destination when playback outlives the page.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub use_local_favorites: bool,
    #[serde(skip_serializing)]
    pub heartbeat_recommendation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloadable: Option<bool>,
    pub license: String,
    pub album: String,
    pub artist: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    pub title: String,
    pub items: Vec<Item>,
    pub more: bool,
    pub offset: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub op: String,
    #[serde(default)]
    pub args: Value,
}
impl Request {
    pub fn new(op: &str, args: Value) -> Self {
        Self {
            op: op.into(),
            args,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}
impl SourceError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
        }
    }
}
impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for SourceError {}
pub type SourceResult = Result<Value, SourceError>;
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DownloadQuality {
    Standard,
    High,
    Lossless,
    Hires,
}
impl DownloadQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::High => "high",
            Self::Lossless => "lossless",
            Self::Hires => "hires",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub abi: u32,
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_page_size: Option<std::num::NonZeroU16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub download_qualities: Vec<DownloadQuality>,
    pub network: Vec<String>,
    pub media: Vec<String>,
    #[serde(default)]
    pub navigation: Vec<Navigation>,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub login_methods: Vec<LoginMethod>,
}
impl Manifest {
    pub fn supports_likes(&self) -> bool {
        !self
            .capabilities
            .iter()
            .any(|c| matches!(c.as_str(), "anonymous" | "readOnly"))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Navigation {
    pub title: String,
    pub op: String,
    #[serde(default)]
    pub args: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Setting {
    pub key: String,
    pub label: String,
    pub options: Vec<String>,
    pub default: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoginMethod {
    pub id: String,
    pub name: String,
}
pub trait MusicSource {
    fn call(&mut self, request: Request) -> SourceResult;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackMode {
    Sequential,
    RepeatAll,
    RepeatOne,
    Shuffle,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Queue {
    pub items: Vec<Item>,
    pub index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_origin: Option<ResourceKey>,
    // Keep the existing queue format and remember the mode to restore after shuffle.
    #[serde(default)]
    repeat: u8,
    #[serde(default)]
    shuffle: bool,
}
impl Queue {
    pub fn playback_mode(&self) -> PlaybackMode {
        match (self.shuffle, self.repeat) {
            (true, _) => PlaybackMode::Shuffle,
            (false, 1) => PlaybackMode::RepeatAll,
            (false, 2) => PlaybackMode::RepeatOne,
            _ => PlaybackMode::Sequential,
        }
    }

    pub fn cycle_playback_mode(&mut self) {
        match self.playback_mode() {
            PlaybackMode::Sequential => self.repeat = 1,
            PlaybackMode::RepeatAll => self.repeat = 2,
            PlaybackMode::RepeatOne => self.shuffle = true,
            PlaybackMode::Shuffle => {
                self.shuffle = false;
                self.repeat = 0;
            }
        }
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
    }

    pub fn advance(&mut self, natural: bool, random: u64) -> Option<Item> {
        self.advance_available(natural, random, |_| true)
    }

    pub fn advance_available(
        &mut self,
        natural: bool,
        random: u64,
        playable: impl Fn(&Item) -> bool,
    ) -> Option<Item> {
        if self.items.is_empty() {
            self.index = None;
            return None;
        }
        let mode = self.playback_mode();
        let cursor = self.index.filter(|&i| i < self.items.len());
        let first_from = |start: usize| {
            self.items[start..]
                .iter()
                .position(&playable)
                .map(|i| start + i)
        };
        let next = match (mode, cursor) {
            (PlaybackMode::Shuffle, _) => {
                let indices: Vec<_> = self
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| playable(t))
                    .map(|(i, _)| i)
                    .collect();
                let count = indices.len();
                if count == 0 {
                    return None;
                }
                let pos = cursor.and_then(|i| indices.binary_search(&i).ok());
                indices[match pos {
                    Some(p) if count > 1 => (p + 1 + random as usize % (count - 1)) % count,
                    _ => random as usize % count,
                }]
            }
            (_, None) => first_from(0)?,
            (PlaybackMode::RepeatOne, Some(i)) if natural && playable(&self.items[i]) => i,
            (PlaybackMode::RepeatAll, Some(i)) => first_from(i + 1).or_else(|| first_from(0))?,
            (_, Some(i)) => first_from(i + 1)?,
        };
        self.index = Some(next);
        self.items.get(next).cloned()
    }
    pub fn remove(&mut self, n: usize) {
        if n >= self.items.len() {
            return;
        }
        self.album_origin = None;
        self.items.remove(n);
        self.index = match self.index {
            Some(i) if i == n => None,
            Some(i) if i > n => Some(i - 1),
            x => x,
        };
    }
}
pub fn parse_lrc(input: &str) -> Vec<(u64, String)> {
    parse_timed_lrc(input)
        .into_iter()
        .map(|line| (line.start_ms, line.text))
        .collect()
}

#[derive(Debug, PartialEq)]
pub struct LyricLine {
    pub start_ms: u64,
    pub text: String,
    /// Enhanced LRC timestamps and their UTF-8 byte positions in `text`.
    pub words: Vec<(u64, usize)>,
}

fn lyric_timestamp(tag: &str) -> Option<u64> {
    let (m, s) = tag.split_once(':')?;
    let (m, s) = (m.parse::<u64>().ok()?, s.parse::<f64>().ok()?);
    (s.is_finite() && s >= 0.0).then(|| m.saturating_mul(60000).saturating_add((s * 1000.0) as u64))
}

pub fn parse_timed_lrc(input: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut offset = 0i64;
    let input = input.trim_start_matches('\u{feff}');
    for line in input.lines() {
        if let Some(v) = line
            .strip_prefix("[offset:")
            .and_then(|v| v.strip_suffix(']'))
        {
            offset = v.parse().unwrap_or(0);
        }
    }
    for line in input.lines() {
        let mut tail = line;
        let mut stamps = Vec::new();
        while let Some(rest) = tail.strip_prefix('[') {
            let Some((tag, next)) = rest.split_once(']') else {
                break;
            };
            if let Some(time) = lyric_timestamp(tag) {
                stamps.push(time);
            }
            tail = next;
        }
        let Some(&first) = stamps.first() else {
            continue;
        };
        let mut text = String::new();
        let mut words = Vec::new();
        while let Some((before, rest)) = tail.split_once('<') {
            text.push_str(before);
            if let Some((tag, after)) = rest.split_once('>')
                && let Some(time) = lyric_timestamp(tag)
            {
                words.push((time, text.len()));
                tail = after;
            } else {
                text.push('<');
                tail = rest;
            }
        }
        text.push_str(tail);
        if words.first().is_some_and(|(_, byte)| *byte > 0) {
            words.insert(0, (first, 0));
        }
        // Malformed timing must not make the highlighted text run backwards.
        if words.windows(2).any(|pair| pair[0].0 > pair[1].0) {
            words.clear();
        }
        for t in stamps {
            out.push(LyricLine {
                start_ms: t.saturating_add_signed(offset),
                text: text.clone(),
                words: words
                    .iter()
                    .map(|&(time, byte)| {
                        let shifted = time as i128 - first as i128 + t as i128 + offset as i128;
                        (shifted.clamp(0, u64::MAX as i128) as u64, byte)
                    })
                    .collect(),
            });
        }
    }
    out.sort_by_key(|line| line.start_ms);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enhanced_lrc_keeps_word_times_offsets_and_repeated_lines() {
        let lines = parse_timed_lrc(
            "\u{feff}[offset:-500]\n[00:02.00][00:12.00]<00:02.20>你<00:03.00>好<00:04.00>\n[00:16.00]",
        );
        assert_eq!(
            lines[0],
            LyricLine {
                start_ms: 1500,
                text: "你好".into(),
                words: vec![(1700, 0), (2500, 3), (3500, 6)],
            }
        );
        assert_eq!(lines[1].words, vec![(11700, 0), (12500, 3), (13500, 6)]);
        assert_eq!(lines[2].text, "");
        assert_eq!(
            parse_lrc("[00:01]literal <b> & **text**")[0].1,
            "literal <b> & **text**"
        );
        assert!(
            parse_timed_lrc("[00:01]<00:03>坏<00:02>时间")[0]
                .words
                .is_empty()
        );
    }

    #[test]
    fn queue_end_and_remove() {
        let mut q = Queue {
            items: vec![Item::default(); 2],
            index: Some(0),
            ..Default::default()
        };
        assert!(q.advance(true, 0).is_some());
        assert!(q.advance(true, 0).is_none());
        q.remove(0);
        assert_eq!(q.index, Some(0));
        q.cycle_playback_mode();
        assert!(q.advance(true, 0).is_some());
    }

    #[test]
    fn playback_mode_drives_manual_and_automatic_advance() {
        use PlaybackMode::*;
        let mut q = Queue {
            items: vec![Item::default(); 3],
            index: Some(2),
            ..Default::default()
        };
        assert_eq!(q.playback_mode(), Sequential);
        assert!(q.advance(true, 0).is_none());
        q.cycle_playback_mode();
        assert_eq!(q.playback_mode(), RepeatAll);
        assert!(q.advance(true, 0).is_some());
        assert_eq!(q.index, Some(0));
        q.cycle_playback_mode();
        assert_eq!(q.playback_mode(), RepeatOne);
        assert!(q.advance(true, 1).is_some());
        assert_eq!(q.index, Some(0));
        assert!(q.advance(false, 1).is_some());
        assert_eq!(q.index, Some(1));
        q.cycle_playback_mode();
        assert_eq!(q.playback_mode(), Shuffle);
        assert!(q.advance(true, 1).is_some());
        assert_eq!(q.index, Some(0));
        q.index = None;
        assert!(q.advance(false, 2).is_some());
        assert_eq!(q.index, Some(2));
        q.items.truncate(1);
        q.index = Some(0);
        assert!(q.advance(true, 0).is_some());
        q.cycle_playback_mode();
        assert_eq!(q.playback_mode(), Sequential);
        assert!(q.advance(true, 0).is_none());
    }

    #[test]
    fn disabled_entries_are_skipped_in_every_mode() {
        let mut queue = Queue {
            items: (0..4)
                .map(|i| Item {
                    unavailable: i % 2 == 0,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let advance = |q: &mut Queue, natural| {
            q.advance_available(natural, 0, |i| !i.unavailable)
                .map(|_| q.index.unwrap())
        };
        assert_eq!(advance(&mut queue, false), Some(1));
        assert_eq!(advance(&mut queue, true), Some(3));
        assert_eq!(advance(&mut queue, true), None);
        queue.cycle_playback_mode();
        assert_eq!(advance(&mut queue, true), Some(1));
        queue.cycle_playback_mode();
        assert_eq!(advance(&mut queue, true), Some(1));
        queue.items[1].unavailable = true;
        assert_eq!(advance(&mut queue, true), Some(3));
        queue.cycle_playback_mode();
        assert_eq!(advance(&mut queue, false), Some(3));
        queue.items[3].unavailable = true;
        assert_eq!(advance(&mut queue, false), None);
    }

    #[test]
    fn legacy_queue_restores_one_mode_and_remembers_the_previous_repeat_setting() {
        let old = serde_json::json!({
            "items": [{"title":"A"}], "index":0, "repeat":2, "shuffle":true
        });
        let mut queue: Queue = serde_json::from_value(old).unwrap();
        assert_eq!(queue.playback_mode(), PlaybackMode::Shuffle);
        queue.toggle_shuffle();
        assert_eq!(queue.playback_mode(), PlaybackMode::RepeatOne);
        queue.toggle_shuffle();
        let saved = serde_json::to_value(&queue).unwrap();
        assert_eq!(saved["repeat"], 2);
        assert_eq!(saved["shuffle"], true);
        let restored: Queue = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.playback_mode(), PlaybackMode::Shuffle);
        assert_eq!(restored.items[restored.index.unwrap()].title, "A");
    }
    #[test]
    fn lrc_multiple_offset() {
        assert_eq!(
            parse_lrc("[offset:-500]\n[00:01.20][00:02.30]你好"),
            vec![(700, "你好".into()), (1800, "你好".into())]
        );
        assert_eq!(parse_lrc("[18446744073709551615:59]long")[0].0, u64::MAX);
    }
}

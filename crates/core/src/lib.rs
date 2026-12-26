use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

mod queue_items;
pub use queue_items::{QueueItems, QueuePage};

pub const ABI_VERSION: u32 = 1;
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct ResourceKey {
    pub source: String,
    pub id: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Queue {
    pub items: QueueItems,
    pub index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_origin: Option<ResourceKey>,
    // Keep the existing queue format and remember the mode to restore after shuffle.
    #[serde(default)]
    repeat: u8,
    #[serde(default)]
    shuffle: bool,
    // The cursor always indexes items. Only the playback order changes in shuffle mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shuffle_order: Arc<Vec<usize>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    override_repeat: bool,
}
impl Queue {
    /// Preserve all mode and cursor fields, including the transient repeat
    /// override. Large sequences have independent lifetimes in the store.
    pub fn storage_parts(&self) -> (Self, Arc<Vec<usize>>) {
        let mut header = self.clone();
        header.items = QueueItems::default();
        let order = std::mem::take(&mut header.shuffle_order);
        (header, order)
    }

    pub fn with_sequences(mut self, items: QueueItems, order: Vec<usize>) -> Self {
        self.items = items;
        self.shuffle_order = Arc::new(order);
        self
    }

    pub fn same_except_covers(&self, other: &Self) -> bool {
        self.storage_parts() == other.storage_parts() && self.items.same_except_covers(&other.items)
    }

    pub fn playback_mode(&self) -> PlaybackMode {
        match (self.shuffle, self.repeat) {
            (true, _) => PlaybackMode::Shuffle,
            (false, 1) => PlaybackMode::RepeatAll,
            (false, 2) => PlaybackMode::RepeatOne,
            _ => PlaybackMode::Sequential,
        }
    }

    pub fn cycle_playback_mode(&mut self) {
        self.override_repeat = false;
        match self.playback_mode() {
            PlaybackMode::Sequential => self.repeat = 1,
            PlaybackMode::RepeatAll => self.repeat = 2,
            PlaybackMode::RepeatOne => self.shuffle = true,
            PlaybackMode::Shuffle => {
                self.shuffle = false;
                self.shuffle_order = Arc::default();
                self.repeat = 0;
            }
        }
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        self.shuffle_order = Arc::default();
        self.override_repeat = false;
    }

    pub fn replace(&mut self, items: impl Into<QueueItems>, index: Option<usize>, random: u64) {
        self.items = items.into();
        self.index = index;
        self.album_origin = None;
        self.override_repeat = false;
        self.shuffle_order = Arc::default();
        self.prepare_order(random);
    }

    // Called before first display, including when loading a pre-shuffle-order queue.
    pub fn prepare_order(&mut self, random: u64) {
        self.index = self.index.filter(|&i| i < self.items.len());
        if !self.shuffle {
            self.shuffle_order = Arc::default();
            return;
        }
        if self.shuffle_order.len() == self.items.len() {
            let mut seen = vec![false; self.items.len()];
            if self
                .shuffle_order
                .iter()
                .all(|&i| i < seen.len() && !std::mem::replace(&mut seen[i], true))
            {
                return;
            }
        }
        self.shuffle_order = Arc::new(self.shuffled_indices(random, self.index));
    }

    fn shuffled_indices(&self, random: u64, first: Option<usize>) -> Vec<usize> {
        let mut order: Vec<_> = (0..self.items.len()).collect();
        if let Some(i) = first {
            order.swap(0, i);
        }
        order[usize::from(first.is_some())..].shuffle(&mut StdRng::seed_from_u64(random));
        order
    }

    pub fn playback_order(
        &self,
    ) -> impl DoubleEndedIterator<Item = usize> + ExactSizeIterator + '_ {
        (0..self.items.len()).map(|i| self.shuffle_order.get(i).copied().unwrap_or(i))
    }

    pub fn position(&self) -> Option<usize> {
        self.position_of(self.index?)
    }

    pub fn position_of(&self, index: usize) -> Option<usize> {
        if self.shuffle_order.is_empty() {
            return (index < self.items.len()).then_some(index);
        }
        self.shuffle_order.iter().position(|&i| i == index)
    }

    pub fn push(&mut self, item: Item) {
        self.album_origin = None;
        if self.shuffle && self.shuffle_order.len() == self.items.len() {
            Arc::make_mut(&mut self.shuffle_order).push(self.items.len());
        }
        self.items.push(item);
    }

    /// Move the exact queue entry, including when two entries have the same resource key.
    pub fn play_next(&mut self, index: usize) -> bool {
        if self.index == Some(index) || index >= self.items.len() {
            return false;
        }
        let mut target = self.position().map_or(0, |i| i + 1);
        if self.shuffle {
            let Some(from) = self.shuffle_order.iter().position(|&i| i == index) else {
                return false;
            };
            Arc::make_mut(&mut self.shuffle_order).remove(from);
            target -= usize::from(from < target);
            Arc::make_mut(&mut self.shuffle_order).insert(target, index);
        } else {
            // A broken deferred page supplies unavailable rows to the view.
            // Never move one of these placeholders into a healthy page.
            if !self.items.is_readable(index)
                || (target < self.items.len() && !self.items.is_readable(target))
            {
                return false;
            }
            if index < target {
                target -= 1;
                self.index = Some(target - 1);
            }
            self.items.move_to(index, target);
        }
        self.album_origin = None;
        self.override_repeat = self.playback_mode() == PlaybackMode::RepeatOne;
        true
    }

    pub fn select(&mut self, index: usize) {
        self.index = Some(index);
        self.override_repeat = false;
    }

    /// Explicit song selection starts a new round. Automatic advancement and resume use select.
    pub fn select_manually(&mut self, index: usize, random: u64) {
        self.select(index);
        if self.shuffle {
            self.shuffle_order = Arc::new(self.shuffled_indices(random, self.index));
        }
    }

    /// Insert at a displayed position without disturbing the underlying playlist or cursor.
    pub fn insert_shuffled(&mut self, position: usize, item: Item) {
        debug_assert!(self.shuffle && self.shuffle_order.len() == self.items.len());
        Arc::make_mut(&mut self.shuffle_order).insert(position, self.items.len());
        self.items.push(item);
    }

    pub fn retain(&mut self, keep: impl FnMut(&Item) -> bool) {
        self.retain_items(false, keep);
    }

    /// Exclude temporary in-memory entries without opening untouched pages.
    pub fn retain_loaded(&mut self, keep: impl FnMut(&Item) -> bool) {
        self.retain_items(true, keep);
    }

    fn retain_items(&mut self, loaded_only: bool, mut keep: impl FnMut(&Item) -> bool) {
        // Sequential playback only needs the new cursor. A permutation
        // additionally needs a compact mapping from old to new positions.
        let mut remap =
            (!self.shuffle_order.is_empty()).then(|| Vec::with_capacity(self.items.len()));
        let mut old = 0;
        let mut next = 0;
        let mut cursor = None;
        self.items.retain(loaded_only, |item| {
            let retain = item.is_none_or(&mut keep);
            if let Some(indices) = &mut remap {
                indices.push(if retain { next } else { usize::MAX });
            }
            if retain && self.index == Some(old) {
                cursor = Some(next);
            }
            old += 1;
            next += usize::from(retain);
            retain
        });
        self.index = cursor;
        if let Some(indices) = remap {
            Arc::make_mut(&mut self.shuffle_order).retain_mut(|i| {
                *i = indices[*i];
                *i != usize::MAX
            });
        }
    }

    pub fn previous_available(&mut self, playable: impl Fn(&Item) -> bool) -> Option<Item> {
        let end = self.position().unwrap_or(0).max(1);
        let index = self
            .playback_order()
            .take(end)
            .rfind(|&i| playable(&self.items.item(i)))?;
        self.select(index);
        Some((*self.items.item(index)).clone())
    }

    /// UI markers may stop early to avoid paging in the entire queue.
    /// Actual playback always considers every candidate in the same order.
    pub fn next_candidates(&self, natural: bool) -> impl Iterator<Item = usize> + '_ {
        let mode = self.playback_mode();
        let repeat = self.index.filter(|&i| {
            mode == PlaybackMode::RepeatOne
                && natural
                && !self.override_repeat
                && i < self.items.len()
        });
        let start = self.position().map_or(0, |i| i + 1);
        let wrap = if mode == PlaybackMode::RepeatAll {
            start
        } else {
            0
        };
        repeat
            .into_iter()
            .chain(self.playback_order().skip(start))
            .chain(self.playback_order().take(wrap))
    }

    pub fn next_index(&self, natural: bool, playable: impl Fn(&Item) -> bool) -> Option<usize> {
        self.next_candidates(natural)
            .find(|&i| playable(&self.items.item(i)))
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
        if self.shuffle && self.shuffle_order.len() != self.items.len() {
            self.prepare_order(random);
        }
        let next = if let Some(next) = self.next_index(natural, &playable) {
            next
        } else if self.shuffle {
            // A fresh round must not immediately repeat the previous song when alternatives exist.
            let mut order = self.shuffled_indices(random, None);
            let first = order
                .iter()
                .position(|&i| Some(i) != self.index && playable(&self.items.item(i)))
                .or_else(|| order.iter().position(|&i| playable(&self.items.item(i))))?;
            order.swap(0, first);
            self.shuffle_order = Arc::new(order);
            self.shuffle_order[0]
        } else {
            return None;
        };
        self.select(next);
        self.items.get(next).as_deref().cloned()
    }
    pub fn remove(&mut self, n: usize) {
        if !self.items.is_readable(n) {
            return;
        }
        self.album_origin = None;
        if self.index == Some(n) || self.index.map_or(0, |i| i + 1) == n {
            self.override_repeat = false;
        }
        Arc::make_mut(&mut self.shuffle_order).retain(|&i| i != n);
        for i in Arc::make_mut(&mut self.shuffle_order) {
            if *i > n {
                *i -= 1;
            }
        }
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
            items: vec![Item::default(); 2].into(),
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
            items: vec![Item::default(); 3].into(),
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
        q.prepare_order(1);
        let order: Vec<_> = q.playback_order().collect();
        assert_eq!(order[0], 1);
        assert!(q.advance(true, 1).is_some());
        assert_eq!(q.index, Some(order[1]));
        q.index = None;
        assert!(q.advance(false, 2).is_some());
        assert_eq!(q.index, Some(order[0]));
        q.items = vec![(*q.items.item(0)).clone()].into();
        q.index = Some(0);
        assert!(q.advance(true, 0).is_some());
        q.cycle_playback_mode();
        assert_eq!(q.playback_mode(), Sequential);
        assert!(q.advance(true, 0).is_none());
    }

    fn tracks(n: usize) -> Vec<Item> {
        (0..n)
            .map(|i| Item {
                title: i.to_string(),
                key: ResourceKey {
                    source: "netease".into(),
                    id: i.to_string(),
                },
                kind: "track".into(),
                ..Default::default()
            })
            .collect()
    }

    fn titles(q: &Queue) -> Vec<String> {
        q.playback_order()
            .map(|i| q.items.item(i).title.clone())
            .collect()
    }

    #[test]
    fn shuffle_follows_the_same_round_after_back_skip_and_restart() {
        let mut q = Queue::default();
        q.toggle_shuffle();
        q.replace(tracks(7), Some(3), 42);
        let order: Vec<_> = q.playback_order().collect();
        assert_eq!(order[0], 3);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..7).collect::<Vec<_>>());
        q.items.item_mut(order[1]).unavailable = true;
        let available = |t: &Item| !t.unavailable;
        q.advance_available(false, 12, available).unwrap();
        assert_eq!(q.index, Some(order[2]));
        assert_eq!(q.previous_available(available).unwrap().title, "3");
        q = serde_json::from_value(serde_json::to_value(q).unwrap()).unwrap();
        q.prepare_order(20);
        for &expected in &order[2..] {
            assert_eq!(q.next_index(true, available), Some(expected));
            q.advance_available(true, 20, available).unwrap();
            assert_eq!(q.index, Some(expected));
        }
        q.advance_available(false, 30, available).unwrap();
        assert_ne!(q.index, order.last().copied());
        assert_eq!(q.position(), Some(0));
        q.toggle_shuffle();
        assert_eq!(titles(&q), ["0", "1", "2", "3", "4", "5", "6"]);
    }

    #[test]
    fn play_next_moves_before_or_after_cursor_and_overrides_repeat_once() {
        let mut q = Queue::default();
        q.replace(tracks(5), Some(2), 0);
        assert!(!q.play_next(2));
        assert!(q.play_next(0));
        assert_eq!(titles(&q), ["1", "2", "0", "3", "4"]);
        assert_eq!(q.index, Some(1));
        q.cycle_playback_mode();
        q.cycle_playback_mode();
        assert!(q.play_next(4));
        assert!(q.play_next(2));
        assert_eq!(titles(&q), ["1", "2", "4", "0", "3"]);
        assert_eq!(q.advance(true, 0).unwrap().title, "4");
        assert_eq!(q.advance(true, 0).unwrap().title, "4");
        assert_eq!(q.advance(false, 0).unwrap().title, "0");
        q.replace(tracks(2), None, 0);
        assert!(q.play_next(1));
        assert_eq!(q.index, None);
        assert_eq!(q.advance(true, 0).unwrap().title, "1");
    }

    #[test]
    fn restored_shuffle_repairs_missing_or_invalid_orders_before_display() {
        for order in [vec![], vec![1, 1, 0], vec![9, 0, 1]] {
            let mut queue: Queue = serde_json::from_value(serde_json::json!({
                "items": tracks(3), "index": 2, "shuffle": true, "shuffle_order": order
            }))
            .unwrap();
            queue.prepare_order(12);
            assert_eq!(queue.position(), Some(0));
            let mut order: Vec<_> = queue.playback_order().collect();
            order.sort_unstable();
            assert_eq!(order, [0, 1, 2]);
        }
    }

    #[test]
    fn only_manual_selection_reshuffles_the_round_even_for_the_same_song() {
        let mut q = Queue::default();
        q.toggle_shuffle();
        q.replace(tracks(10), Some(3), 42);
        let first_round = titles(&q);
        q.select_manually(3, 17);
        assert_eq!(q.position(), Some(0));
        assert_ne!(first_round, titles(&q));
        let second_round = titles(&q);
        assert_eq!(q.advance(false, 11).unwrap().title, second_round[1]);
        assert_eq!(q.previous_available(|_| true).unwrap().title, "3");
        assert_eq!(titles(&q), second_round);
        q.toggle_shuffle();
        q.select_manually(3, 73);
        assert_eq!(q.position(), Some(3));
        assert_eq!(q.advance(true, 0).unwrap().title, "4");
    }

    #[test]
    fn shuffle_edits_keep_the_cursor_and_the_remaining_order() {
        let mut q = Queue::default();
        q.toggle_shuffle();
        q.replace(tracks(5), Some(2), 4);
        let before = titles(&q);
        q.advance(false, 0).unwrap();
        q.play_next(2);
        let mut expected = before.clone();
        expected.swap(0, 1);
        assert_eq!(titles(&q), expected);
        assert_eq!(q.position(), Some(0));
        q.push(Item {
            title: "added".into(),
            ..Default::default()
        });
        q.play_next(5);
        q.remove(2);
        expected[1] = "added".into();
        assert_eq!(titles(&q), expected);
        assert_eq!(q.advance(true, 0).unwrap().title, "added");
        q.replace(tracks(5), Some(4), 8);
        assert_eq!(q.position(), Some(0));
        assert_eq!(titles(&q)[0], "4");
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
        queue.items.item_mut(1).unavailable = true;
        assert_eq!(advance(&mut queue, true), Some(3));
        queue.cycle_playback_mode();
        assert_eq!(advance(&mut queue, false), Some(3));
        queue.items.item_mut(3).unavailable = true;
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
        assert_eq!(restored.items.item(restored.index.unwrap()).title, "A");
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

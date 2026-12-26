//! A queue and its snapshots share a bounded LRU and one lazy read-ahead worker.
use super::{
    Contents, Item, QueuePage,
    scratch::{Chunk, Scratch},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
};

type Loader = dyn FnMut(Option<usize>) -> Option<Vec<Item>> + Send;

#[derive(Default)]
pub(super) struct Sequence {
    last: Option<usize>,
    run: u8,
}

impl Sequence {
    // Three distinct ascending rows in the same page. Random lookups and
    // repainting one row should not cause disk traffic or advance the window.
    pub(super) fn advancing(&mut self, index: usize, offset: usize) -> bool {
        if self.last == Some(index) {
            return false;
        }
        self.run = if offset > 0 && self.last == index.checked_sub(1) {
            self.run.saturating_add(1)
        } else {
            1
        };
        self.last = Some(index);
        self.run == 3
    }
}

#[derive(Default)]
pub(super) struct Cache {
    pub(super) scratch: Scratch,
    entries: Mutex<VecDeque<(usize, Arc<Contents>)>>,
    next_slot: AtomicUsize,
    sequence: Mutex<Sequence>,
    worker: OnceLock<Option<SyncSender<Source>>>,
}

impl Cache {
    pub(super) fn advancing(&self, index: usize, offset: usize) -> bool {
        self.sequence.lock().unwrap().advancing(index, offset)
    }

    #[cfg(test)]
    pub(super) fn prefetch_started(&self) -> bool {
        self.worker.get().is_some()
    }

    pub(super) fn prefetch(&self, source: Source) {
        if source.cached(false).is_some() {
            return;
        }
        // At most one queued request behind the current read. Dropping the
        // last directory closes the channel; no idle worker owns the cache.
        let worker = self.worker.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Source>(1);
            std::thread::Builder::new()
                .name("queue-prefetch".into())
                .spawn(move || {
                    while let Ok(page) = rx.recv() {
                        page.load(false, None);
                    }
                })
                .ok()
                .map(|_| tx)
        });
        if let Some(tx) = worker {
            let _ = tx.try_send(source);
        }
    }
}

#[derive(Clone)]
pub(super) struct Source {
    pub(super) len: usize,
    pub(super) staged: Option<Arc<Chunk>>,
    // A demand read can join a background read of the same immutable page.
    loader: Arc<Mutex<Box<Loader>>>,
    slot: usize,
    cache: Arc<Cache>,
}

impl Source {
    pub(super) fn new(
        len: usize,
        load: impl FnMut(Option<usize>) -> Option<Vec<Item>> + Send + 'static,
        cache: &Arc<Cache>,
    ) -> Self {
        Self {
            len,
            staged: None,
            loader: Arc::new(Mutex::new(Box::new(load))),
            slot: cache.next_slot.fetch_add(1, Ordering::Relaxed),
            cache: cache.clone(),
        }
    }

    pub(super) fn staged(len: usize, chunk: Chunk, cache: &Arc<Cache>) -> Self {
        let data = Arc::new(chunk);
        let read = data.clone();
        let mut source = Self::new(
            len,
            move |_| serde_json::from_str(&read.read().ok()?).ok(),
            cache,
        );
        source.staged = Some(data);
        source
    }

    pub(super) fn attach(&mut self, cache: &Arc<Cache>) {
        self.slot = cache.next_slot.fetch_add(1, Ordering::Relaxed);
        self.cache = cache.clone();
    }

    pub(super) fn cached(&self, touch: bool) -> Option<Arc<Contents>> {
        self.resident(touch).filter(|page| page.single.is_none())
    }

    pub(super) fn resident(&self, touch: bool) -> Option<Arc<Contents>> {
        let mut entries = self.cache.entries.lock().unwrap();
        let index = entries.iter().position(|(slot, _)| *slot == self.slot)?;
        if touch && index != 0 {
            let hit = entries.remove(index).unwrap();
            entries.push_front(hit);
            return Some(entries[0].1.clone());
        }
        Some(entries[index].1.clone())
    }

    pub(super) fn remember(&self, data: Arc<Contents>) {
        let mut entries = self.cache.entries.lock().unwrap();
        // Promotion from one song to its whole page consumes no new slot.
        if let Some(i) = entries.iter().position(|(slot, _)| *slot == self.slot) {
            entries.remove(i);
        } else if entries.len() == QueuePage::CACHE_PAGES {
            entries.pop_back();
        }
        entries.push_front((self.slot, data));
    }

    pub(super) fn read(&self) -> Arc<Contents> {
        self.cached(true)
            .unwrap_or_else(|| self.load(true, None).unwrap())
    }

    pub(super) fn item(&self, index: usize) -> Arc<Item> {
        let data = self
            .resident(true)
            .filter(|data| data.includes(index))
            .unwrap_or_else(|| self.load(true, Some(index)).unwrap());
        data.items[if data.single.is_some() { 0 } else { index }].clone()
    }

    fn load(&self, demand: bool, mut index: Option<usize>) -> Option<Arc<Contents>> {
        // No directory or cache lock is held during SQLite I/O.
        let mut loader = self.loader.lock().unwrap();
        if let Some(hit) = self.resident(demand) {
            if hit.single.is_none() || hit.single == index {
                return Some(hit);
            }
            // A second distinct row means the caller is browsing this page.
            index = None;
        }
        let items =
            loader(index).filter(|v| v.len() == self.len || (index.is_some() && v.len() == 1));
        let loaded = Arc::new(match items {
            Some(items) => Contents {
                single: if items.len() == self.len { None } else { index },
                items: QueuePage::handles(items),
                failed: false,
            },
            // A speculative error must not poison a later explicit read.
            None if !demand => return None,
            None => {
                let missing = Arc::new(Item {
                    title: "无法读取歌曲".into(),
                    unavailable: true,
                    ..Default::default()
                });
                Contents {
                    single: None,
                    items: vec![missing; self.len],
                    failed: true,
                }
            }
        });
        // A transient staging error must not outlive the failed read.
        if !loaded.failed || self.staged.is_none() {
            self.remember(loaded.clone());
        }
        Some(loaded)
    }
}

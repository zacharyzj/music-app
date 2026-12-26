use crate::Item;
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

mod cache;
mod scratch;
use cache::{Cache, Source};

#[derive(Clone, Default)]
struct Contents {
    items: Vec<Arc<Item>>,
    failed: bool,
    // A cache entry can hold one re-decoded song. Never used by edit,
    // serialization, iteration or any operation needing the complete page.
    single: Option<usize>,
}

impl Contents {
    fn includes(&self, index: usize) -> bool {
        self.single.is_none_or(|only| only == index)
    }
}

#[derive(Clone)]
enum Storage {
    Resident(Arc<Contents>),
    Backed(Source),
}

/// Only reloadable pages can be evicted. A caller owns the
/// returned song handle, so recycling its page cannot invalidate a borrow.
pub struct QueuePage(Mutex<Storage>);

impl Clone for QueuePage {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.storage()))
    }
}

impl QueuePage {
    pub const SIZE: usize = 128;
    pub const CACHE_PAGES: usize = 32;

    pub fn deferred(
        len: usize,
        load: impl Fn() -> Option<Vec<Item>> + Send + Sync + 'static,
    ) -> Self {
        Self::indexed(len, move |_| load().filter(|v| v.len() == len))
    }

    /// An indexed loader may return a single requested item after validating
    /// the full underlying page. None as the argument requires all rows.
    pub fn indexed(
        len: usize,
        load: impl FnMut(Option<usize>) -> Option<Vec<Item>> + Send + 'static,
    ) -> Self {
        assert!((1..=Self::SIZE).contains(&len));
        Self(Mutex::new(Storage::Backed(Source::new(
            len,
            load,
            &Arc::default(),
        ))))
    }

    fn storage(&self) -> Storage {
        self.0.lock().unwrap().clone()
    }

    // A consuming map().collect() can retain the much larger Vec<Item>
    // allocation for the pointers. Keep loaded pages compact.
    fn handles(items: Vec<Item>) -> Vec<Arc<Item>> {
        let mut handles = Vec::with_capacity(items.len());
        handles.extend(items.into_iter().map(Arc::new));
        handles
    }

    pub fn from_items(items: Vec<Item>) -> Self {
        assert!((1..=Self::SIZE).contains(&items.len()));
        Self::ready(Self::handles(items))
    }

    fn ready(items: Vec<Arc<Item>>) -> Self {
        Self(Mutex::new(Storage::Resident(Arc::new(Contents {
            items,
            single: None,
            failed: false,
        }))))
    }

    pub fn len(&self) -> usize {
        match &*self.0.lock().unwrap() {
            Storage::Resident(contents) => contents.items.len(),
            Storage::Backed(source) => source.len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn loaded(&self) -> Option<Arc<Contents>> {
        self.resident().filter(|page| page.single.is_none())
    }

    fn item(&self, offset: usize) -> Arc<Item> {
        match self.storage() {
            Storage::Resident(data) => data.items[offset].clone(),
            Storage::Backed(source) => source.item(offset),
        }
    }

    fn resident(&self) -> Option<Arc<Contents>> {
        match &*self.0.lock().unwrap() {
            Storage::Resident(data) => Some(data.clone()),
            Storage::Backed(source) => source.resident(false),
        }
    }

    fn read(&self) -> Arc<Contents> {
        match self.storage() {
            Storage::Resident(data) => data,
            Storage::Backed(source) => source.read(),
        }
    }

    fn edit(page: &mut Arc<Self>) -> &mut Vec<Arc<Item>> {
        Self::try_edit(page, true).expect("unreadable staged queue page")
    }

    fn try_edit(page: &mut Arc<Self>, allow_placeholder: bool) -> Option<&mut Vec<Arc<Item>>> {
        let storage = Arc::make_mut(page).0.get_mut().unwrap();
        if let Storage::Backed(source) = storage {
            let contents = source.read();
            // A legacy caller can mark a damaged database page unsavable.
            // Never detach the only copy of an uncommitted scratch page.
            if contents.failed && (!allow_placeholder || source.staged.is_some()) {
                return None;
            }
            *storage = Storage::Resident(contents);
        }
        let Storage::Resident(data) = storage else {
            unreachable!()
        };
        if data.failed && !allow_placeholder {
            return None;
        }
        Some(&mut Arc::make_mut(data).items)
    }

    // A staging failure only costs memory. Never discard edits, persist
    // unreadable placeholders, or hide transient heartbeat recommendations.
    fn stage(&self, cache: &Arc<Cache>) {
        let mut storage = self.0.lock().unwrap();
        if let Storage::Resident(data) = &*storage
            && !data.failed
            && !data.items.iter().any(|item| item.heartbeat_recommendation)
            && let Ok(json) = serde_json::to_vec(&data.items)
            && let Ok(chunk) = cache.scratch.store(&json)
        {
            *storage = Storage::Backed(Source::staged(data.items.len(), chunk, cache));
        }
    }

    /// Reuse the exact bytes staged during editing. An I/O error aborts the
    /// save instead of publishing a missing or partially read page.
    pub fn encoded(&self) -> serde_json::Result<String> {
        if let Storage::Backed(source) = self.storage()
            && let Some(data) = source.staged
        {
            return data.read().map_err(serde_json::Error::io);
        }
        serde_json::to_string(self)
    }

    fn checked<E: serde::ser::Error>(&self) -> Result<Arc<Contents>, E> {
        let contents = self.read();
        if contents.failed {
            return Err(E::custom("cannot save an unreadable queue page"));
        }
        Ok(contents)
    }
}

impl Serialize for QueuePage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.checked::<S::Error>()?.items.serialize(serializer)
    }
}

#[derive(Clone)]
struct Segment {
    end: usize,
    page: Arc<QueuePage>,
}

/// Exclusive end offsets permit binary search even after local edits split
/// pages or leave short interior pages. Snapshots share the directory too.
#[derive(Clone, Default)]
pub struct QueueItems(Arc<Vec<Segment>>, Arc<Cache>, VecDeque<usize>);

impl std::fmt::Debug for QueueItems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueueItems")
            .field("len", &self.len())
            .field("pages", &self.0.len())
            .finish()
    }
}

impl PartialEq for QueueItems {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        if self.len() != other.len() {
            return false;
        }
        if self
            .0
            .iter()
            .map(|s| s.end)
            .eq(other.0.iter().map(|s| s.end))
        {
            return self.0.iter().zip(other.0.iter()).all(|(a, b)| {
                Arc::ptr_eq(&a.page, &b.page) || a.page.read().items == b.page.read().items
            });
        }
        self.iter().eq(other.iter())
    }
}
impl Eq for QueueItems {}

// Keep the original flat JSON representation for legacy sessions and exports.
impl Serialize for QueueItems {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for page in self.pages() {
            for item in &page.checked::<S::Error>()?.items {
                seq.serialize_element(item)?;
            }
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for QueueItems {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut result = Self::default();
        for item in Vec::<Arc<Item>>::deserialize(d)? {
            result.push_handle(item);
        }
        Ok(result)
    }
}

impl FromIterator<Item> for QueueItems {
    fn from_iter<I: IntoIterator<Item = Item>>(items: I) -> Self {
        let mut list = Self::default();
        for item in items {
            list.push(item);
        }
        list
    }
}

impl From<Vec<Item>> for QueueItems {
    fn from(items: Vec<Item>) -> Self {
        items.into_iter().collect()
    }
}

impl QueueItems {
    pub fn item(&self, index: usize) -> Arc<Item> {
        self.get(index).expect("queue index out of bounds")
    }

    /// The library supplies an anonymous temporary file in its private
    /// directory. The callback must create a fresh, private, read/write
    /// file on every call. Pure memory queues work without a filesystem.
    pub fn enable_staging(
        &self,
        open: impl Fn() -> std::io::Result<std::fs::File> + Send + Sync + 'static,
    ) {
        self.1.scratch.enable(open);
    }

    // Keep the most recently edited pages mutable. Positions belong to this
    // directory only; a saved snapshot may have different offsets after COW.
    fn editing(&mut self, page: usize) {
        if !self.1.scratch.enabled() || self.2.front() == Some(&page) {
            return;
        }
        if let Some(i) = self.2.iter().position(|&p| p == page) {
            self.2.remove(i);
        } else if self.2.len() == QueuePage::CACHE_PAGES {
            let old = self.2.pop_back().unwrap();
            self.0[old].page.stage(&self.1);
        }
        self.2.push_front(page);
    }

    /// For a known good row. Use try_item_mut for fallible disk reads.
    pub fn item_mut(&mut self, index: usize) -> &mut Item {
        let (page, offset) = self.locate(index);
        self.editing(page);
        let items = QueuePage::edit(&mut Arc::make_mut(&mut self.0)[page].page);
        Arc::make_mut(&mut items[offset])
    }

    pub fn try_item_mut(&mut self, index: usize) -> Option<&mut Item> {
        let (page, offset) = self.locate(index);
        if page >= self.0.len() {
            return None;
        }
        self.editing(page);
        let items = QueuePage::try_edit(&mut Arc::make_mut(&mut self.0)[page].page, false)?;
        Some(Arc::make_mut(&mut items[offset]))
    }

    pub fn from_pages(pages: impl IntoIterator<Item = QueuePage>) -> Self {
        let mut end = 0;
        let cache = Arc::default();
        let segments = pages
            .into_iter()
            .filter(|page| !page.is_empty())
            .map(|mut page| {
                if let Storage::Backed(source) = page.0.get_mut().unwrap() {
                    source.attach(&cache);
                }
                end += page.len();
                Segment {
                    end,
                    page: Arc::new(page),
                }
            })
            .collect();
        Self(Arc::new(segments), cache, VecDeque::new())
    }

    /// Install an immutable loader only after a durable write. Existing list
    /// views share this page; an edit made after the save was staged has
    /// already detached its own copy. Never recycle the previous slot.
    pub fn bind_saved_page(
        &self,
        page: usize,
        load: impl Fn() -> Option<Vec<Item>> + Send + Sync + 'static,
    ) {
        let len = self.0[page].page.len();
        self.bind_indexed_page(page, move |_| load().filter(|v| v.len() == len));
    }

    /// As with QueuePage::indexed, Some(row) can be served by just that row.
    pub fn bind_indexed_page(
        &self,
        page: usize,
        load: impl FnMut(Option<usize>) -> Option<Vec<Item>> + Send + 'static,
    ) {
        let mut storage = self.0[page].page.0.lock().unwrap();
        let (len, warm) = match &*storage {
            Storage::Resident(data) => (data.items.len(), Some(data.clone())),
            Storage::Backed(old) => (old.len, old.cached(false)),
        };
        let source = Source::new(len, load, &self.1);
        if let Some(data) = warm {
            source.remember(data);
        }
        *storage = Storage::Backed(source);
    }

    pub fn pages(&self) -> impl ExactSizeIterator<Item = &QueuePage> {
        self.0.iter().map(|s| s.page.as_ref())
    }

    pub fn shares_storage(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    // Used only on a revision conflict. A passive cover reply should never
    // take the playback cursor back from a more recent session.
    pub(super) fn same_except_covers(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().zip(other.0.iter()).all(|(left, right)| {
                if Arc::ptr_eq(&left.page, &right.page) {
                    return true;
                }
                let (Some(a), Some(b)) = (left.page.loaded(), right.page.loaded()) else {
                    return false;
                };
                left.end == right.end
                    && a.items.len() == b.items.len()
                    && a.items.iter().zip(&b.items).all(|(old, new)| {
                        if Arc::ptr_eq(old, new) {
                            return true;
                        }
                        let mut item = old.as_ref().clone();
                        item.cover.clone_from(&new.cover);
                        &item == new.as_ref()
                    })
            })
    }

    fn locate(&self, index: usize) -> (usize, usize) {
        let page = self.0.partition_point(|s| s.end <= index);
        let start = if page == 0 { 0 } else { self.0[page - 1].end };
        (page, index - start)
    }

    pub fn len(&self) -> usize {
        self.0.last().map_or(0, |s| s.end)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<Arc<Item>> {
        let (page, offset) = self.locate(index);
        let item = self.0.get(page)?.page.item(offset);
        if page + 1 < self.0.len() && self.1.advancing(index, offset) {
            self.prefetch_next(page);
        }
        Some(item)
    }

    /// Passive UI checks must not expand their read budget via prefetch.
    pub fn peek(&self, index: usize) -> Arc<Item> {
        let (page, offset) = self.locate(index);
        self.0[page].page.item(offset)
    }

    fn prefetch_next(&self, page: usize) {
        if let Some(next) = self.0.get(page + 1)
            && let Storage::Backed(source) = next.page.storage()
        {
            self.1.prefetch(source);
        }
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = Arc<Item>> + ExactSizeIterator + '_ {
        // Keep only the current page during a scan. Avoid a cache lock and
        // binary search per song. Reverse and skipped accesses stay lazy.
        let mut range = 0..0;
        let mut current = None;
        let mut page = 0;
        let mut sequence = cache::Sequence::default();
        (0..self.len()).map(move |i| {
            if !range.contains(&i) {
                let (p, offset) = self.locate(i);
                page = p;
                range = i - offset..self.0[p].end;
                current = Some(self.0[p].page.read());
            }
            if sequence.advancing(i, i - range.start) {
                self.prefetch_next(page);
            }
            current.as_ref().unwrap().items[i - range.start].clone()
        })
    }

    /// A staged page can be loaded on demand, but is still a pending edit.
    pub fn is_backed(&self, index: usize) -> bool {
        self.0
            .get(self.locate(index).0)
            .is_some_and(|s| matches!(&*s.page.0.lock().unwrap(), Storage::Backed(source) if source.staged.is_none()))
    }

    pub fn is_readable(&self, index: usize) -> bool {
        self.0
            .get(self.locate(index).0)
            .is_some_and(|s| !s.page.read().failed)
    }

    pub fn is_loaded(&self, index: usize) -> bool {
        let (page, offset) = self.locate(index);
        self.0
            .get(page)
            .and_then(|s| s.page.resident())
            .is_some_and(|data| data.includes(offset))
    }

    pub fn has_unloaded(&self) -> bool {
        self.pages().any(|p| p.loaded().is_none())
    }

    /// Inspection must not refresh recency or load a missing page.
    pub fn loaded(&self) -> impl Iterator<Item = (usize, Arc<Item>)> + '_ {
        self.0
            .iter()
            .filter_map(|s| Some((s.end - s.page.len(), s.page.resident()?)))
            .flat_map(|(base, data)| {
                let start = base + data.single.unwrap_or(0);
                (0..data.items.len()).map(move |i| (start + i, data.items[i].clone()))
            })
    }

    pub fn push(&mut self, item: Item) {
        self.push_handle(Arc::new(item));
    }

    fn push_handle(&mut self, item: Arc<Item>) {
        let end = self.len() + 1;
        let append = self
            .0
            .last()
            .is_some_and(|s| s.page.len() < QueuePage::SIZE && !s.page.read().failed);
        self.editing(self.0.len() - usize::from(append));
        let pages = Arc::make_mut(&mut self.0);
        if append {
            let last = pages.last_mut().unwrap();
            QueuePage::edit(&mut last.page).push(item);
            last.end = end;
        } else {
            pages.push(Segment {
                end,
                page: Arc::new(QueuePage::ready(vec![item])),
            });
        }
    }

    pub(super) fn move_to(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let item = self.remove(from);
        if to == self.len() {
            self.push_handle(item);
            return;
        }
        let (page, offset) = self.locate(to);
        self.editing(page);
        let pages = Arc::make_mut(&mut self.0);
        for s in &mut pages[page..] {
            s.end += 1;
        }
        let items = QueuePage::edit(&mut pages[page].page);
        items.insert(offset, item);
        if items.len() > QueuePage::SIZE {
            let tail = items.split_off(QueuePage::SIZE / 2);
            let end = pages[page].end;
            pages[page].end -= tail.len();
            for p in &mut self.2 {
                if *p > page {
                    *p += 1;
                }
            }
            pages.insert(
                page + 1,
                Segment {
                    end,
                    page: Arc::new(QueuePage::ready(tail)),
                },
            );
            self.editing(page + 1);
        }
    }

    pub(super) fn remove(&mut self, index: usize) -> Arc<Item> {
        let (page, offset) = self.locate(index);
        self.editing(page);
        let pages = Arc::make_mut(&mut self.0);
        let item = QueuePage::edit(&mut pages[page].page).remove(offset);
        for s in &mut pages[page..] {
            s.end -= 1;
        }
        if pages[page].page.is_empty() {
            pages.remove(page);
            self.2.retain_mut(|p| {
                if *p == page {
                    return false;
                }
                if *p > page {
                    *p -= 1;
                }
                true
            });
        }
        item
    }

    pub(super) fn retain(
        &mut self,
        loaded_only: bool,
        mut keep: impl FnMut(Option<&Item>) -> bool,
    ) {
        let mut end = 0;
        let stage = self.1.scratch.enabled() && self.0.len() > QueuePage::CACHE_PAGES;
        let previous = std::mem::take(&mut self.2);
        let mut old = 0;
        let mut retained = 0;
        Arc::make_mut(&mut self.0).retain_mut(|s| {
            // Decide which rows are visible before spilling any edits.
            // A single decoded row participates without loading its neighbors.
            let data = if loaded_only {
                s.page.resident()
            } else {
                Some(s.page.read())
            };
            // Unavailable placeholder rows are not real songs. Filtering
            // them could drop the only remaining copy of an unreadable page.
            let data = data.filter(|page| !page.failed);
            let mut kept = [false; QueuePage::SIZE];
            let mut all = true;
            for (offset, flag) in kept[..s.page.len()].iter_mut().enumerate() {
                let item = data.as_ref().and_then(|page| match page.single {
                    None => Some(page.items[offset].as_ref()),
                    Some(i) if i == offset => Some(page.items[0].as_ref()),
                    _ => None,
                });
                *flag = keep(item);
                all &= *flag;
            }
            drop(data);
            if !all {
                let mut flags = kept.into_iter();
                QueuePage::edit(&mut s.page).retain(|_| flags.next().unwrap());
            }
            if !s.page.is_empty() {
                if stage && !all {
                    s.page.stage(&self.1);
                } else if previous.contains(&old) {
                    self.2.push_front(retained);
                }
                retained += 1;
            }
            old += 1;
            end += s.page.len();
            s.end = end;
            !s.page.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_page_splits_removals_and_filtering_match_a_flat_list() {
        let mut flat: Vec<_> = (0..1024)
            .map(|i| Item {
                title: i.to_string(),
                ..Default::default()
            })
            .collect();
        let mut items = QueueItems::from(flat.clone());
        for i in 0..800 {
            let from = (i * 131 + 13) % flat.len();
            let to = (i * 71 + 41) % flat.len();
            let item = flat.remove(from);
            flat.insert(to, item);
            items.move_to(from, to);
            if i % 3 == 0 {
                items.remove(to);
                flat.remove(to);
            }
            if i % 5 == 0 {
                let item = Item {
                    title: format!("tail {i}"),
                    ..Default::default()
                };
                items.push(item.clone());
                flat.push(item);
            }
            assert_eq!(items.len(), flat.len());
            assert!(
                items
                    .pages()
                    .all(|p| (1..=QueuePage::SIZE).contains(&p.len()))
            );
        }
        assert!(
            items
                .iter()
                .map(|item| (*item).clone())
                .eq(flat.iter().cloned())
        );
        let mut queue = crate::Queue::default();
        queue.replace(items, Some(152), 0);
        queue.retain(|t| !t.title.contains('3'));
        flat.retain(|t| !t.title.contains('3'));
        assert!(
            queue
                .items
                .iter()
                .map(|item| (*item).clone())
                .eq(flat.iter().cloned())
        );
        assert_eq!(queue.items, QueueItems::from(flat));
    }

    #[test]
    fn filtering_transient_items_keeps_hidden_pages_unread_and_remaps_shuffle() {
        let mut queue = crate::Queue::default();
        let pages =
            (0..4).map(|_| QueuePage::deferred(QueuePage::SIZE, || panic!("unrequested page")));
        queue.toggle_shuffle();
        queue.replace(QueueItems::from_pages(pages), Some(153), 23);
        let order: Vec<_> = queue.playback_order().collect();
        queue.insert_shuffled(
            2,
            Item {
                heartbeat_recommendation: true,
                ..Default::default()
            },
        );
        queue.retain_loaded(|item| !item.heartbeat_recommendation);
        assert_eq!(queue.index, Some(153));
        assert_eq!(queue.playback_order().collect::<Vec<_>>(), order);
        assert_eq!(queue.items.loaded().count(), 0);
    }

    #[test]
    fn eviction_preserves_borrowed_songs_and_recent_pages_across_snapshots() {
        let pages = (0..QueuePage::CACHE_PAGES + 2).map(|i| {
            QueuePage::deferred(2, move || {
                Some(vec![
                    Item {
                        title: i.to_string(),
                        ..Default::default()
                    },
                    Item::default(),
                ])
            })
        });
        let list = QueueItems::from_pages(pages);
        let copy = list.clone();
        let held = list.item(2);
        let neighbor = Arc::downgrade(&copy.item(3));
        for i in 0..QueuePage::CACHE_PAGES {
            copy.item(i * 2);
        }
        assert!(list.is_loaded(2));
        // Touch page zero and inspect all pages without changing their recency.
        let first = list.item(0);
        assert_eq!(list.loaded().count(), 2 * QueuePage::CACHE_PAGES);
        copy.item(2 * QueuePage::CACHE_PAGES);
        assert!(!copy.is_loaded(2));
        assert!(neighbor.upgrade().is_none());
        assert!(Arc::ptr_eq(&first, &copy.item(0)));
        assert_eq!(held.title, "1");
        let reloaded = list.item(2);
        assert!(!Arc::ptr_eq(&held, &reloaded));
        assert_eq!(held, reloaded);
    }

    #[test]
    fn sequential_reads_prefetch_only_one_neighbor_and_share_inflight_loads() {
        use std::{sync::mpsc, time::Duration};

        let (calls, called) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let list = QueueItems::from_pages([
            QueuePage::from_items(vec![Item::default(); 8]),
            QueuePage::deferred(8, move || {
                calls.send(()).unwrap();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                Some(vec![
                    Item {
                        title: "next".into(),
                        ..Default::default()
                    };
                    8
                ])
            }),
            QueuePage::deferred(8, || panic!("must not chain prefetch")),
        ]);
        for i in [7, 1, 1, 1, 3, 0, 1] {
            list.item(i);
        }
        for i in 0..8 {
            list.peek(i);
        }
        assert!(!list.1.prefetch_started());
        list.item(2);
        called.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!list.is_loaded(8));
        let copy = list.clone();
        let read = std::thread::spawn(move || copy.item(8));
        resume.send(()).unwrap();
        let next = read.join().unwrap();
        assert_eq!(next.title, "next");
        assert!(Arc::ptr_eq(&next, &list.item(8)));
        assert!(called.try_recv().is_err());
        assert!(!list.is_loaded(16));
    }

    #[test]
    fn a_failed_prefetch_cannot_cache_an_unavailable_placeholder() {
        use std::{
            sync::{
                atomic::{AtomicUsize, Ordering},
                mpsc,
            },
            time::Duration,
        };

        let (sent, first) = mpsc::channel();
        let attempt = AtomicUsize::new(0);
        let list = QueueItems::from_pages([
            QueuePage::from_items(vec![Item::default(); 4]),
            QueuePage::deferred(1, move || {
                if attempt.fetch_add(1, Ordering::Relaxed) == 0 {
                    sent.send(()).unwrap();
                    return None;
                }
                Some(vec![Item {
                    title: "recovered".into(),
                    ..Default::default()
                }])
            }),
        ]);
        assert_eq!(list.iter().take(3).count(), 3);
        first.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(list.item(4).title, "recovered");
        assert!(list.is_readable(4));
    }

    #[test]
    fn snapshots_share_unchanged_tracks_and_preserve_serialized_order() {
        let mut list: QueueItems = (0..3)
            .map(|i| Item {
                title: i.to_string(),
                ..Default::default()
            })
            .collect();
        let saved = list.clone();
        assert!(Arc::ptr_eq(&saved.0, &list.0));
        list.item_mut(1).cover = "new.png".into();
        list.move_to(2, 0);
        assert!(Arc::ptr_eq(&list.item(0), &saved.item(2)));
        assert!(Arc::ptr_eq(&list.item(1), &saved.item(0)));
        assert_eq!(list.item(2).cover, "new.png");
        assert!(saved.item(1).cover.is_empty());
        let json = serde_json::to_string(&list).unwrap();
        let flat: Vec<Item> = serde_json::from_str(&json).unwrap();
        assert_eq!(flat[0].title, "2");
        assert_eq!(flat[2].cover, "new.png");
        assert_eq!(serde_json::from_str::<QueueItems>(&json).unwrap(), list);
    }
}

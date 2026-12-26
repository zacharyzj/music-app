//! A queue header changes on every skip. Keep it separate from the layout,
//! the random permutation, and small independently replaceable item pages.
use super::*;
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, OnceCell},
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

mod json;

fn enable_staging(items: &QueueItems, root: &Path) {
    let root = root.to_owned();
    items.enable_staging(move || tempfile::tempfile_in(&root));
}

const HEADER: &str = "queue-v2";
const LAYOUT: &str = "queue-layout";
const ORDER: &str = "queue-shuffle";
const PAGE: usize = QueuePage::SIZE;
const LAST_ID: &str = "queue-last-page-id";

fn page_items(
    db: &Connection,
    block: Block,
    decoder: &mut json::Decoder,
    index: Option<usize>,
) -> Result<Vec<Item>> {
    let mut statement = db.prepare_cached("SELECT data FROM queue_pages WHERE id=?1")?;
    let mut rows = statement.query([block.id])?;
    let row = rows.next()?.context("missing queue page")?;
    let items = decoder.decode(row.get_ref(0)?.as_str()?, block.len, index)?;
    Ok(items)
}

#[derive(Serialize, Deserialize)]
struct Header {
    revision: String,
    count: usize,
    queue: Queue,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Block {
    id: i64,
    len: usize,
}

type Reader = Arc<Mutex<Connection>>;

/// One short-lived read transaction per page. All loaders created on this
/// Library share a connection, even across many autosaves.
#[derive(Default)]
pub(super) struct PageStore {
    reader: OnceCell<Reader>,
    pending: Cell<Option<Pending>>,
}

impl PageStore {
    fn reader(&self, root: &Path) -> Result<Reader> {
        if let Some(reader) = self.reader.get() {
            return Ok(reader.clone());
        }
        let conn = Connection::open_with_flags(
            root.join("library.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        conn.busy_timeout(std::time::Duration::from_millis(25))?;
        Ok(self
            .reader
            .get_or_init(|| Arc::new(Mutex::new(conn)))
            .clone())
    }

    pub(super) fn take(&self) -> Option<Pending> {
        self.pending.take()
    }
}

fn loader(reader: Reader, block: Block) -> impl FnMut(Option<usize>) -> Option<Vec<Item>> {
    let mut decoder = json::Decoder::default();
    move |index| {
        let db = reader.lock().ok()?;
        match page_items(&db, block, &mut decoder, index) {
            Ok(items) => Some(items),
            Err(err) => {
                eprintln!("Cannot load queue page {}: {err:#}", block.id);
                None
            }
        }
    }
}

/// Keep the exact saved directory alive. Later edits detach via COW, so the
/// callback can never mark a newer, uncommitted version of a page clean.
pub(super) struct Pending {
    items: QueueItems,
    blocks: Arc<Vec<Block>>,
    previous_high: i64,
    revision: String,
}

impl Pending {
    pub(super) fn committed(self, db: &Library) {
        // A caller may roll back to a savepoint, then commit the enclosing
        // transaction. Never bind IDs from a discarded or superseded layout.
        let Ok(Some(header)) = db.try_get_serialized::<Header>(HEADER) else {
            return;
        };
        if header.revision != self.revision {
            return;
        }
        let Ok(reader) = db.pages.reader(&db.root) else {
            // The save succeeded. If a reader cannot be opened, keep the
            // in-memory edits instead of losing the only readable copy.
            return;
        };
        enable_staging(&self.items, &db.root);
        let bind = |i: usize, block| {
            self.items
                .bind_indexed_page(i, loader(reader.clone(), block));
        };
        let mut start = 0;
        let mut current = None;
        for (i, &block) in self.blocks.iter().enumerate() {
            let end = start + block.len;
            if block.id > self.previous_high {
                if header
                    .queue
                    .index
                    .is_some_and(|index| (start..end).contains(&index))
                {
                    current = Some((i, block));
                } else {
                    bind(i, block);
                }
            }
            start = end;
        }
        // Seed the current page last to keep it warm even on a full save.
        if let Some((i, block)) = current {
            bind(i, block);
        }
    }
}

/// The actual committed queue (after heartbeat filtering), plus a small layout.
/// This snapshot may be used on either the autosave or shutdown connection.
#[derive(Default)]
pub struct QueueSnapshot {
    queue: Queue,
    revision: Option<String>,
    blocks: Arc<Vec<Block>>,
}

impl QueueSnapshot {
    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    /// Read in the same transaction as the playback position. A legacy record
    /// stays intact until the first successful paged save.
    pub fn load(db: &Library) -> Result<Self> {
        ensure!(!db.db.is_autocommit(), "queue load requires a transaction");
        match Self::read(db) {
            // A damaged session must not prevent opening the music library.
            // The checkpoint will leave it intact until the first queue edit.
            Err(err) if !err.is::<rusqlite::Error>() => {
                eprintln!("Unable to restore the saved queue: {err:#}");
                Ok(Self::default())
            }
            result => result,
        }
    }

    fn read(db: &Library) -> Result<Self> {
        // Once migrated, an older player writing its own empty queue must
        // not shadow the paged session.
        let Some(header) = db.try_get_serialized::<Header>(HEADER)? else {
            return Ok(Self {
                queue: db.try_get_serialized("queue")?.unwrap_or_default(),
                ..Self::default()
            });
        };
        let blocks: Vec<Block> = db
            .try_get_serialized(LAYOUT)?
            .context("missing queue layout")?;
        let order = db
            .try_get_serialized(ORDER)?
            .context("missing queue order")?;
        // Keep the active page in the same read snapshot as the resume point.
        // Other pages are immutable and fetched on demand. Short independent
        // reads let SQLite checkpoint its WAL even if the player stays open.
        let active = header.queue.index.filter(|&i| i < header.count);
        let mut pages = Vec::with_capacity(blocks.len());
        let mut seen = HashSet::with_capacity(blocks.len());
        let mut start = 0;
        for &block in &blocks {
            ensure!(
                (1..=PAGE).contains(&block.len) && seen.insert(block.id),
                "invalid queue page"
            );
            if active.is_some_and(|index| (start..start + block.len).contains(&index)) {
                let page = match page_items(&db.db, block, &mut json::Decoder::default(), None) {
                    Ok(items) => QueuePage::from_items(items),
                    Err(err) if !err.is::<rusqlite::Error>() => {
                        eprintln!("Cannot restore active queue page {}: {err:#}", block.id);
                        QueuePage::deferred(block.len, || None)
                    }
                    Err(err) => return Err(err),
                };
                pages.push(page);
            } else {
                let reader = db.pages.reader(&db.root)?;
                pages.push(QueuePage::indexed(block.len, loader(reader, block)));
            }
            start += block.len;
        }
        ensure!(start == header.count, "incomplete queue");
        let items = QueueItems::from_pages(pages);
        enable_staging(&items, &db.root);
        Ok(Self {
            queue: header.queue.with_sequences(items, order),
            revision: Some(header.revision),
            blocks: Arc::new(blocks),
        })
    }

    /// A player with an older queue must not overwrite a newer player's
    /// resume point with its periodic clock updates.
    pub fn is_current(&self, db: &Library) -> Result<bool> {
        match db.try_get_serialized::<Header>(HEADER) {
            Ok(header) => Ok(header.as_ref().map(|h| &h.revision) == self.revision.as_ref()),
            Err(err) if !err.is::<rusqlite::Error>() => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Publish the returned snapshot only after the surrounding transaction
    /// commits. In particular, a failed resume-point write must undo page edits.
    pub fn save(&self, db: &Library, next: &Queue) -> Result<Self> {
        ensure!(!db.db.is_autocommit(), "queue save requires a transaction");
        let (queue, order) = next.storage_parts();
        let current = self.revision.is_some() && self.is_current(db)?;
        // Page IDs are local to a particular committed layout. Never use a
        // stale mapping after a different writer replaced the session.
        let mut previous_high = None;
        let blocks = if current && self.queue.items.shares_storage(&next.items) {
            self.blocks.clone()
        } else {
            // Do not reuse an old rowid, even after a full replacement. A
            // second instance can still hold a lazy reference to that ID.
            // Older paged players assign implicit rowids and do not update
            // LAST_ID, so also check rows they may have added since migration.
            let maximum: i64 =
                db.db
                    .query_row("SELECT coalesce(max(id),0) FROM queue_pages", [], |r| {
                        r.get(0)
                    })?;
            let last = maximum.max(db.try_get_serialized::<i64>(LAST_ID)?.unwrap_or(0));
            let blocks = if current {
                self.update_pages(&db.db, &next.items, last)?
            } else {
                db.db.execute("DELETE FROM queue_pages", [])?;
                db.db.execute("DELETE FROM kv WHERE key='queue'", [])?;
                Self::default().update_pages(&db.db, &next.items, last)?
            };
            // Also persist the initial high-water mark on a clear or deletion.
            let high = blocks.iter().map(|p| p.id).max().unwrap_or(0).max(last);
            db.set_serialized(LAST_ID, &high)?;
            db.set_serialized(LAYOUT, &blocks)?;
            previous_high = Some(last);
            Arc::new(blocks)
        };
        if !current || order != self.queue.storage_parts().1 {
            db.set_serialized(ORDER, &order)?;
        }
        let header = Header {
            revision: uuid::Uuid::new_v4().to_string(),
            count: next.items.len(),
            queue,
        };
        db.set_serialized(HEADER, &header)?;
        // Several saves in one transaction publish only its final layout.
        let pending = db.pages.take();
        if let Some(high) = previous_high {
            if !blocks.is_empty() {
                db.pages.pending.set(Some(Pending {
                    items: next.items.clone(),
                    blocks: blocks.clone(),
                    previous_high: pending.map_or(high, |old| old.previous_high.min(high)),
                    revision: header.revision.clone(),
                }));
            }
        } else if let Some(mut pending) = pending
            && self.revision.as_ref() == Some(&pending.revision)
        {
            // A second save may only have advanced the playback cursor.
            pending.revision.clone_from(&header.revision);
            db.pages.pending.set(Some(pending));
        }
        Ok(Self {
            queue: next.clone(),
            revision: Some(header.revision),
            blocks,
        })
    }

    /// COW edits replace only the affected pages. Unchanged pages retain
    /// their identity even when an insertion/deletion shifts every later row.
    /// Neither comparing nor reusing a page needs to read its contents.
    fn update_pages(
        &self,
        db: &Connection,
        next: &QueueItems,
        mut last: i64,
    ) -> Result<Vec<Block>> {
        let mut old: HashMap<_, _> = self
            .queue
            .items
            .pages()
            .map(std::ptr::from_ref)
            .zip(self.blocks.iter().copied())
            .collect();
        let mut pages = Vec::with_capacity(next.pages().len());
        let mut insert = db.prepare_cached("INSERT INTO queue_pages(id,data) VALUES(?1,?2)")?;
        for page in next.pages() {
            if let Some(block) = old.remove(&std::ptr::from_ref(page)) {
                pages.push(block);
                continue;
            }
            last = last.checked_add(1).context("queue page ID exhausted")?;
            let data = page.encoded()?;
            insert.execute(params![last, data])?;
            pages.push(Block {
                id: last,
                len: page.len(),
            });
        }
        let mut delete = db.prepare_cached("DELETE FROM queue_pages WHERE id=?1")?;
        for block in old.into_values() {
            delete.execute([block.id])?;
        }
        Ok(pages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Queue {
        let mut queue = Queue::default();
        queue.replace(
            (0..(8 * PAGE))
                .map(|n| Item {
                    // Repeated resources must not collapse when adjacent pages move.
                    key: ResourceKey {
                        source: "local".into(),
                        id: (n % 3).to_string(),
                    },
                    kind: "track".into(),
                    title: n.to_string(),
                    ..Default::default()
                })
                .collect::<QueueItems>(),
            Some(4),
            0,
        );
        queue.album_origin = Some(queue.items.item(0).key.clone());
        queue
    }

    #[test]
    fn page_reuse_survives_moves_deletions_metadata_and_shuffle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let mut queue = fixture();
        let mut snapshot = QueueSnapshot::default();
        let mut check = |queue: &Queue, max_pages: usize| -> Result<()> {
            let next = db.transaction(|db| snapshot.save(db, queue))?;
            let old_ids: HashSet<_> = snapshot.blocks.iter().map(|p| p.id).collect();
            let written = next
                .blocks
                .iter()
                .filter(|p| !old_ids.contains(&p.id))
                .count();
            assert!(
                written <= max_pages,
                "wrote {written} pages, expected <= {max_pages}"
            );
            let reader = Library::open(dir.path())?;
            let restored = reader.transaction(QueueSnapshot::load)?;
            assert_eq!(restored.queue(), queue);
            let stored: i64 =
                reader
                    .db
                    .query_row("SELECT count(*) FROM queue_pages", [], |row| row.get(0))?;
            assert_eq!(stored as usize, next.blocks.len());
            snapshot = next;
            Ok(())
        };
        check(&queue, 8)?;
        queue.advance(true, 0);
        check(&queue, 0)?;
        queue.items.item_mut(PAGE + 12).cover = "updated.png".into();
        check(&queue, 1)?;
        queue.push(Item::default());
        check(&queue, 1)?;
        queue.remove(3 * PAGE + 10);
        check(&queue, 1)?;
        assert!(queue.play_next(7 * PAGE + 8));
        check(&queue, 3)?;
        queue.cycle_playback_mode();
        queue.cycle_playback_mode();
        assert!(queue.play_next(5 * PAGE));
        check(&queue, 3)?;
        queue.toggle_shuffle();
        queue.prepare_order(42);
        check(&queue, 0)?;
        queue.advance(true, 123);
        check(&queue, 0)?;
        queue.select_manually(91, 22);
        check(&queue, 0)?;
        queue.remove(99);
        check(&queue, 2)?;
        queue.replace(Vec::new(), None, 0);
        check(&queue, 0)?;
        Ok(())
    }

    #[test]
    fn unreadable_legacy_json_is_preserved_until_an_edit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        db.db.execute("INSERT INTO kv VALUES('queue','{')", [])?;
        let initial = db.transaction(QueueSnapshot::load)?;
        assert_eq!(initial.queue(), &Queue::default());
        let raw: String = db
            .db
            .query_row("SELECT value FROM kv WHERE key='queue'", [], |row| {
                row.get(0)
            })?;
        assert_eq!(raw, "{");
        let queue = fixture();
        db.transaction(|db| initial.save(db, &queue))?;
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &queue);
        Ok(())
    }

    #[test]
    fn paged_queue_takes_precedence_and_a_missing_page_can_be_replaced() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let queue = fixture();
        db.transaction(|db| QueueSnapshot::default().save(db, &queue))?;
        db.set_serialized("queue", &Queue::default())?;
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &queue);
        let header = db.get(HEADER);
        db.db.execute(
            "DELETE FROM queue_pages WHERE id=(SELECT min(id) FROM queue_pages)",
            [],
        )?;
        let damaged = db.transaction(QueueSnapshot::load)?;
        assert_eq!(damaged.queue().items.len(), queue.items.len());
        assert!(damaged.queue().items.item(4).unavailable);
        assert_eq!(damaged.queue().items.item(PAGE), queue.items.item(PAGE));
        assert_eq!(db.get(HEADER), header);
        db.transaction(|db| damaged.save(db, &queue))?;
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &queue);
        Ok(())
    }

    #[test]
    fn legacy_migration_and_page_edits_commit_together() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let mut queue = fixture();
        db.set_serialized("queue", &queue)?;
        let legacy = db.transaction(QueueSnapshot::load)?;
        assert_eq!(legacy.queue(), &queue);
        queue.remove(PAGE);
        let failed: Result<()> = db.transaction(|db| {
            legacy.save(db, &queue)?;
            anyhow::bail!("abort session write")
        });
        assert!(failed.is_err());
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), legacy.queue());
        assert!(db.get(HEADER).is_null());
        let saved = db.transaction(|db| legacy.save(db, &queue))?;
        assert!(db.get("queue").is_null());
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &queue);

        // Another process replaced the entire layout. An old writer must not
        // mix this session's items with the other process's page IDs.
        let other = Library::open(dir.path())?;
        other.transaction(|db| QueueSnapshot::default().save(db, &Queue::default()))?;
        queue.select(42);
        db.transaction(|db| saved.save(db, &queue))?;
        assert_eq!(other.transaction(QueueSnapshot::load)?.queue(), &queue);
        Ok(())
    }

    #[test]
    fn restore_and_incremental_edits_touch_only_requested_pages() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let writer = Library::open(dir.path())?;
        let mut expected = fixture();
        expected.select(4 * PAGE - 1);
        writer.write_transaction(|db| QueueSnapshot::default().save(db, &expected))?;
        let snapshot = {
            let reader = Library::open(dir.path())?;
            reader.transaction(QueueSnapshot::load)?
        };
        let mut queue = snapshot.queue().clone();
        assert_eq!(queue.items.loaded().count(), PAGE);
        assert!(queue.items.is_loaded(4 * PAGE - 1));
        assert!(!queue.items.is_loaded(0));
        // A lazy reader must not pin a WAL snapshot across user actions.
        let busy: i64 = writer
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        assert_eq!(busy, 0);
        assert_eq!(queue.advance(true, 0), expected.advance(true, 0));
        assert_eq!(queue.items.loaded().count(), 2 * PAGE);
        let snapshot = writer.write_transaction(|db| snapshot.save(db, &queue))?;
        for q in [&mut expected, &mut queue] {
            q.items.item_mut(4 * PAGE + 2).cover = "new.jpg".into();
            q.remove(4 * PAGE + 3);
            assert!(q.play_next(6 * PAGE + 4));
            q.push(Item {
                title: "last".into(),
                ..Default::default()
            });
        }
        let saved = writer.write_transaction(|db| snapshot.save(db, &queue))?;
        assert!(!saved.queue().items.is_loaded(0));
        assert!(!saved.queue().items.is_loaded(2 * PAGE));
        assert_eq!(saved.queue().items.loaded().count(), 3 * PAGE);
        let reopened = writer.transaction(QueueSnapshot::load)?;
        assert_eq!(reopened.queue(), &expected);
        assert_eq!(queue, expected);
        Ok(())
    }

    #[test]
    fn a_reader_cannot_resolve_retired_page_ids_to_another_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let other = Library::open(dir.path())?;
        let queue = fixture();
        db.write_transaction(|db| QueueSnapshot::default().save(db, &queue))?;
        let old = other.transaction(QueueSnapshot::load)?;
        let mut replacement = fixture();
        replacement.items.item_mut(2 * PAGE).title = "different session".into();
        db.write_transaction(|db| QueueSnapshot::default().save(db, &replacement))?;
        assert!(!old.queue().items.is_loaded(2 * PAGE));
        assert!(old.queue().items.item(2 * PAGE).unavailable);
        assert_eq!(old.queue().items.len(), queue.items.len());
        // A stale writer must roll back the whole save, including any page
        // deletes, rather than silently storing failed lookups.
        assert!(
            other
                .write_transaction(|db| old.save(db, old.queue()))
                .is_err()
        );
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &replacement);
        Ok(())
    }

    #[test]
    fn a_damaged_hidden_page_is_isolated_without_losing_neighboring_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let queue = fixture();
        let saved = db.write_transaction(|db| QueueSnapshot::default().save(db, &queue))?;
        db.db.execute(
            "UPDATE queue_pages SET data='[]' WHERE id=?1",
            [saved.blocks[5].id],
        )?;
        let snapshot = db.transaction(QueueSnapshot::load)?;
        let mut queue = snapshot.queue().clone();
        assert_eq!(queue.items.loaded().count(), PAGE);
        assert!(queue.items.item(5 * PAGE).unavailable);
        queue.select(5 * PAGE - 1);
        assert!(!queue.play_next(6 * PAGE));
        assert_eq!(queue.index, Some(5 * PAGE - 1));
        assert_eq!(queue.items.item(6 * PAGE).title, (6 * PAGE).to_string());
        assert!(serde_json::to_value(&queue).is_err());
        let before = db.get(HEADER);
        queue.items.item_mut(5 * PAGE).cover = "invalid".into();
        assert!(
            db.write_transaction(|db| snapshot.save(db, &queue))
                .is_err()
        );
        assert_eq!(db.get(HEADER), before);
        Ok(())
    }

    #[test]
    fn no_cursor_and_a_bad_short_tail_do_not_prevent_appending() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let mut q = fixture();
        q.index = None;
        q.push(Item::default());
        let saved = db.write_transaction(|db| QueueSnapshot::default().save(db, &q))?;
        db.db.execute(
            "DELETE FROM queue_pages WHERE id=?1",
            [saved.blocks.last().unwrap().id],
        )?;
        let snapshot = db.transaction(QueueSnapshot::load)?;
        assert_eq!(snapshot.queue().items.loaded().count(), 0);
        let mut q = snapshot.queue().clone();
        q.push(Item {
            title: "new".into(),
            ..Default::default()
        });
        db.write_transaction(|db| snapshot.save(db, &q))?;
        let reopened = db.transaction(QueueSnapshot::load)?;
        assert_eq!(reopened.queue().items.item(0).title, "0");
        assert!(reopened.queue().items.item(8 * PAGE).unavailable);
        assert_eq!(reopened.queue().items.item(8 * PAGE + 1).title, "new");
        Ok(())
    }

    #[test]
    fn dirty_pages_survive_eviction_failed_save_and_a_retry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let mut queue = Queue::default();
        let count = PAGE * (QueuePage::CACHE_PAGES + 6);
        queue.replace(
            (0..count)
                .map(|i| Item {
                    title: i.to_string(),
                    ..Default::default()
                })
                .collect::<QueueItems>(),
            Some(0),
            0,
        );
        db.write_transaction(|db| QueueSnapshot::default().save(db, &queue))?;
        let mut stored = db.transaction(QueueSnapshot::load)?;
        let mut edit = stored.queue().clone();
        edit.items.item_mut(PAGE).title = "edited".into();
        edit.remove(PAGE + 1);
        let failed: Result<()> = db.write_transaction(|db| {
            stored.save(db, &edit)?;
            anyhow::bail!("intentional rollback")
        });
        assert!(failed.is_err());
        for i in (2 * PAGE..count - 1).step_by(PAGE) {
            assert_eq!(edit.items.item(i).title, (i + 1).to_string());
        }
        assert!(edit.items.loaded().count() <= (QueuePage::CACHE_PAGES + 2) * PAGE);
        assert!(!stored.queue().items.is_loaded(PAGE));
        assert_eq!(stored.queue().items.item(PAGE).title, PAGE.to_string());
        assert_eq!(edit.items.item(PAGE).title, "edited");
        stored = db.write_transaction(|db| stored.save(db, &edit))?;
        let fresh = db.transaction(QueueSnapshot::load)?;
        assert_eq!(fresh.queue().items.item(PAGE).title, "edited");
        assert_eq!(
            fresh.queue().items.item(PAGE + 1).title,
            (PAGE + 2).to_string()
        );
        assert_eq!(fresh.queue(), stored.queue());
        Ok(())
    }

    #[test]
    fn only_the_final_committed_layout_can_release_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let mut q = fixture();
        db.write_transaction(|db| {
            db.db.execute_batch("SAVEPOINT trial")?;
            QueueSnapshot::default().save(db, &q)?;
            db.db.execute_batch("ROLLBACK TO trial; RELEASE trial;")?;
            Ok(())
        })?;
        assert!(!q.items.is_backed(0));
        let result = db.write_transaction(|db| {
            let saved = QueueSnapshot::default().save(db, &q)?;
            q.items.item_mut(PAGE).title = "changed".into();
            let saved = saved.save(db, &q)?;
            q.select(PAGE);
            saved.save(db, &q)
        })?;
        assert!(q.items.is_backed(0));
        assert!(q.items.is_backed(PAGE));
        assert_eq!(result.queue(), &q);
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &q);
        Ok(())
    }

    #[test]
    fn committed_edits_rejoin_the_shared_cache_without_reopening() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut q = Queue::default();
        let count = PAGE * (QueuePage::CACHE_PAGES + 12);
        q.replace(
            (0..count)
                .map(|i| Item {
                    title: i.to_string(),
                    ..Default::default()
                })
                .collect::<QueueItems>(),
            Some(0),
            0,
        );
        let db = Library::open(dir.path())?;
        let original = db.write_transaction(|db| QueueSnapshot::default().save(db, &q))?;
        assert!(q.items.is_backed(0));
        assert!(q.items.is_loaded(0));
        assert_eq!(q.items.loaded().count(), PAGE * QueuePage::CACHE_PAGES);

        // A failed COMMIT (not just a callback error) must leave the pages
        // dirty. Neither a later transaction nor a stale view can adopt them.
        for i in (0..count).step_by(PAGE) {
            q.items.item_mut(i).cover = "saved".into();
        }
        let view = q.clone();
        let early = Arc::downgrade(&view.items.item(PAGE));
        db.db.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE parents(id INTEGER PRIMARY KEY);
             CREATE TABLE children(id INTEGER REFERENCES parents(id) DEFERRABLE INITIALLY DEFERRED);"
        )?;
        let failed = db.write_transaction(|db| {
            let _ = original.save(db, &q)?;
            db.db.execute("INSERT INTO children VALUES(42)", [])?;
            Ok(())
        });
        assert!(failed.is_err());
        assert!(db.transaction(|db| original.is_current(db))?);
        assert!(!view.items.is_backed(PAGE));
        // Most recent pages stay mutable; earlier dirty pages can already
        // be staged. Verify their contents after rollback, not just the size.
        assert!(q.items.loaded().count() < count);
        for i in (0..count).step_by(PAGE) {
            assert_eq!(q.items.item(i).cover, "saved");
        }

        let saved = db.write_transaction(|db| {
            let saved = original.save(db, &q)?;
            assert!(!q.items.is_backed(PAGE));
            // An additional mutation before COMMIT must remain dirty.
            q.items.item_mut(2 * PAGE).title = "pending".into();
            Ok(saved)
        })?;
        assert!(!q.items.is_backed(2 * PAGE));
        assert_eq!(q.items.item(2 * PAGE).title, "pending");
        assert!(early.upgrade().is_none());
        assert!(view.items.is_backed(PAGE));
        assert!(!view.items.is_loaded(PAGE));
        assert_eq!(view.items.loaded().count(), PAGE * QueuePage::CACHE_PAGES);
        assert!(view.items.shares_storage(&saved.queue().items));
        assert_eq!(view.items.item(PAGE).cover, "saved");
        assert_eq!(view.items.item(2 * PAGE).title, (2 * PAGE).to_string());

        let previous = db.db.total_changes();
        let saved = db.write_transaction(|db| saved.save(db, &q))?;
        assert!(db.db.total_changes() - previous <= 5);
        assert!(q.items.is_backed(2 * PAGE));
        drop(db);
        for i in (0..count).step_by(PAGE) {
            assert_eq!(q.items.item(i).cover, "saved");
        }
        assert!(!q.items.is_loaded(2 * PAGE));
        assert_eq!(saved.queue().items.item(2 * PAGE).title, "pending");
        Ok(())
    }

    #[test]
    fn a_reopened_queue_can_advance_without_writing_items_or_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let mut q = fixture();
        q.toggle_shuffle();
        q.prepare_order(42);
        db.transaction(|db| QueueSnapshot::default().save(db, &q))?;
        let autosave = Library::open(dir.path())?;
        let loaded = autosave.transaction(QueueSnapshot::load)?;
        let mut q = loaded.queue().clone();
        q.advance(true, 7);
        let changes = autosave.db.total_changes();
        autosave.transaction(|db| loaded.save(db, &q))?;
        assert_eq!(autosave.db.total_changes() - changes, 1);
        assert_eq!(db.transaction(QueueSnapshot::load)?.queue(), &q);
        Ok(())
    }

    #[test]
    fn evicted_rows_promote_on_browsing_and_can_be_filtered() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let count = PAGE * (QueuePage::CACHE_PAGES + 4);
        let mut q = Queue::default();
        q.replace(
            (0..count)
                .map(|i| Item {
                    title: i.to_string(),
                    ..Default::default()
                })
                .collect::<QueueItems>(),
            Some(5 * PAGE),
            0,
        );
        db.write_transaction(|db| QueueSnapshot::default().save(db, &q))?;
        let base = db.transaction(QueueSnapshot::load)?;
        let mut queue = base.queue().clone();
        for i in (0..count).step_by(PAGE) {
            queue.items.peek(i);
        }
        assert!(!queue.items.is_loaded(3));
        assert_eq!(queue.items.peek(3).title, "3");
        assert!(!queue.items.is_loaded(4));
        assert!(
            queue
                .items
                .loaded()
                .any(|(i, item)| i == 3 && item.title == "3")
        );
        assert_eq!(queue.items.peek(4).title, "4");
        assert!(queue.items.is_loaded(0));
        let i = PAGE + 12;
        assert_eq!(queue.items.peek(i).title, i.to_string());
        assert!(!queue.items.is_loaded(i + 1));
        queue.items.item_mut(2 * PAGE).title = "drop".into();
        let target = i.to_string();
        queue.retain_loaded(|item| item.title != target && item.title != "drop");
        assert_eq!(queue.index, Some(5 * PAGE - 2));
        assert_eq!(queue.items.len(), count - 2);
        assert_eq!(queue.items.peek(i).title, (i + 1).to_string());
        db.write_transaction(|db| base.save(db, &queue))?;
        assert_eq!(queue, *db.transaction(QueueSnapshot::load)?.queue());
        Ok(())
    }

    #[test]
    fn staging_failure_preserves_edits_and_short_reads_abort_the_transaction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let original = db.write_transaction(|db| QueueSnapshot::default().save(db, &fixture()))?;
        let count = PAGE * (QueuePage::CACHE_PAGES + 2);
        let mut q = Queue::default();
        q.items
            .enable_staging(|| Err(std::io::ErrorKind::PermissionDenied.into()));
        for i in 0..count {
            q.push(Item {
                title: i.to_string(),
                ..Default::default()
            });
        }
        assert_eq!(q.items.loaded().count(), count);
        assert_eq!(q.items.item(0).title, "0");
        let mut copy = Queue::default();
        let file = tempfile::tempfile()?;
        let writer = file.try_clone()?;
        copy.items.enable_staging(move || writer.try_clone());
        for i in 0..count {
            copy.push((*q.items.peek(i)).clone());
        }
        assert!(!copy.items.is_loaded(0));
        assert!(!copy.items.is_backed(0));
        let view = copy.clone();
        copy.items.item_mut(0).title = "again".into();
        assert_eq!(copy.items.peek(0).title, "again");
        // A same-size mutation is valid UTF-8 and JSON, but must not be
        // committed. A transient error must leave the scratch source usable.
        use std::io::{Read, Seek, Write};
        let mut file = file;
        file.rewind()?;
        let mut backup = Vec::new();
        file.read_to_end(&mut backup)?;
        let altered = backup.iter().position(|&b| b == b'1').unwrap();
        file.seek(std::io::SeekFrom::Start(altered as u64))?;
        file.write_all(b"9")?;
        assert!(db.write_transaction(|db| original.save(db, &view)).is_err());
        file.set_len(0)?;
        assert!(db.write_transaction(|db| original.save(db, &copy)).is_err());
        assert!(copy.items.try_item_mut(PAGE).is_none());
        copy.remove(PAGE);
        copy.retain(|item| !item.unavailable);
        assert_eq!(copy.items.len(), count);
        file.rewind()?;
        file.write_all(&backup)?;
        assert_eq!(copy.items.peek(PAGE).title, PAGE.to_string());
        assert_eq!(view.items.peek(0).title, "0");
        assert_eq!(copy.items.peek(0).title, "again");
        assert!(db.transaction(|db| original.is_current(db))?);
        assert_eq!(
            db.transaction(QueueSnapshot::load)?.queue(),
            original.queue()
        );
        db.write_transaction(|db| original.save(db, &copy))?;
        let restored = db.transaction(QueueSnapshot::load)?;
        assert_eq!(restored.queue().items.peek(0).title, "again");
        assert_eq!(restored.queue().items.peek(PAGE).title, PAGE.to_string());
        Ok(())
    }
}

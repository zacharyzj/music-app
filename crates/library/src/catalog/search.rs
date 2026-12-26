use super::*;
use rusqlite::{Transaction, TransactionBehavior};

mod trigrams;
pub(crate) use trigrams::{Changes, ranges};

#[cfg(test)]
mod tests;

pub(crate) const UPSERT: &str =
    "INSERT INTO catalog_search(path,terms,artist,album) VALUES(?1,?2,?3,?4)
     ON CONFLICT(path) DO UPDATE SET terms=excluded.terms,artist=excluded.artist,album=excluded.album
     WHERE terms<>excluded.terms OR artist<>excluded.artist OR album<>excluded.album";

fn legacy_projection(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT count(*)=2 FROM pragma_table_info('catalog_search')",
        [],
        |row| row.get(0),
    )
}

fn legacy_state(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT count(*)=1 FROM pragma_table_info('catalog_search_state')",
        [],
        |row| row.get(0),
    )
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    let legacy = legacy_projection(db)? || legacy_state(db)?;
    let tx = if legacy {
        Transaction::new_unchecked(db, TransactionBehavior::Immediate)?
    } else {
        db.unchecked_transaction()?
    };
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog_search(
             path TEXT PRIMARY KEY, terms BLOB NOT NULL,
             artist TEXT NOT NULL DEFAULT '', album TEXT NOT NULL DEFAULT ''
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS catalog_groups(
             kind TEXT NOT NULL, path TEXT NOT NULL, name TEXT NOT NULL,
             PRIMARY KEY(kind,path), UNIQUE(kind,name)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS catalog_search_state AS
             SELECT initial AS revision, initial AS group_revision FROM (
                 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM tracks) THEN revision END AS initial
                 FROM catalog_state
             );",
    )?;
    // Older tables have terms but no case-sensitive grouping keys. Invalidate
    // the shared revision in the same transaction that adds the empty columns.
    if legacy_projection(&tx)? {
        tx.execute_batch(
            "ALTER TABLE catalog_search ADD COLUMN artist TEXT NOT NULL DEFAULT '';
             ALTER TABLE catalog_search ADD COLUMN album TEXT NOT NULL DEFAULT '';
             UPDATE catalog_search_state SET revision=NULL;",
        )?;
    }
    // Older writers still publish revision after updating only path and terms.
    // They cannot advance group_revision, so their writes force a safe fallback.
    if legacy_state(&tx)? {
        tx.execute_batch("ALTER TABLE catalog_search_state ADD COLUMN group_revision INTEGER;")?;
    }
    tx.commit()?;
    if let Err(error) = trigrams::install(db) {
        eprintln!("Cannot install optional search index: {error:#}");
    }
    Ok(())
}

fn fields(item: &Item) -> (String, &[String]) {
    if item.kind == "playlist" {
        (item.title.to_lowercase(), &[])
    } else {
        (
            format!("{} {} {}", item.title, item.artist, item.album).to_lowercase(),
            &item.search_aliases,
        )
    }
}

pub(super) fn matches_query(item: &Item, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let (text, aliases) = fields(item);
    text.contains(query)
        || aliases
            .iter()
            .any(|alias| alias.to_lowercase().contains(query))
}

pub(crate) fn terms(item: &Item) -> Vec<u8> {
    let (text, aliases) = fields(item);
    let mut bytes = text.into_bytes();
    for alias in aliases {
        // No UTF-8 query can match across this byte, even if an alias contains NUL.
        bytes.push(0xff);
        bytes.extend_from_slice(alias.to_lowercase().as_bytes());
    }
    bytes
}

pub(crate) fn current(db: &Connection, revision: i64) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT revision IS ?1 AND group_revision IS ?1 FROM catalog_search_state")?
        .query_row([revision], |r| r.get(0))?)
}

pub(crate) fn publish(db: &Connection, revision: i64) -> Result<()> {
    db.execute(
        "UPDATE catalog_search_state SET revision=?1, group_revision=?1
         WHERE revision IS NOT ?1 OR group_revision IS NOT ?1",
        [revision],
    )?;
    Ok(())
}

fn populate(db: &Connection) -> Result<bool> {
    db.execute("DELETE FROM catalog_search", [])?;
    db.execute("DELETE FROM catalog_groups", [])?;
    let mut groups = groups::Changes::new(true);
    let mut select = db.prepare("SELECT data,path FROM tracks ORDER BY path")?;
    let mut insert =
        db.prepare("INSERT INTO catalog_search(path,terms,artist,album) VALUES(?1,?2,?3,?4)")?;
    let mut rows = select.query([])?;
    while let Some(row) = rows.next()? {
        let (Ok(Some(item)), Ok(path)) = (track(row), row.get_ref(1)?.as_str()) else {
            return Ok(false);
        };
        insert.execute(params![path, terms(&item), item.artist, item.album])?;
        groups.record(db, path, &item, false)?;
    }
    groups.finish(db)?;
    Ok(true)
}

// Check both state rows in one snapshot without taking a writer lock.
// NULL means never built. A negative, complemented revision records a failed
// validation so the next scan can skip it until a track actually changes.
fn already_checked(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT s.group_revision IS s.revision AND (
                 (c.unchecked=0 AND s.revision IS c.revision)
                 OR (c.unchecked<>2 AND s.revision IS ~c.revision))
         FROM catalog_state c CROSS JOIN catalog_search_state s",
        )?
        .query_row([], |row| row.get(0))?)
}

/// Backfill legacy or externally edited catalogs once per revision. A malformed
/// snapshot must not publish a partial table or change how the row reader fails.
fn rebuild_projection(db: &Connection) -> Result<()> {
    if already_checked(db)? {
        return Ok(());
    }
    let mut tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    // Another connection may have finished while we waited for the lock.
    if !already_checked(&tx)? {
        let (revision, _, cacheable) = index::page_state(&tx)?;
        if !cacheable {
            return Ok(());
        }
        let mut savepoint = tx.savepoint()?;
        let valid = populate(&savepoint)?;
        if !valid {
            savepoint.rollback()?;
        }
        savepoint.commit()?;
        if valid {
            tx.execute(
                "UPDATE catalog_state SET unchecked=0 WHERE unchecked<>0",
                [],
            )?;
            publish(&tx, revision)?;
        } else {
            publish(&tx, !revision)?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn rebuild(db: &Connection) -> Result<()> {
    rebuild_projection(db)?;
    if let Err(error) = trigrams::rebuild(db) {
        // A later scan can retry. The exact substring query remains available.
        eprintln!("Cannot prepare optional search index: {error:#}");
    }
    Ok(())
}

pub(super) fn read(
    db: &Connection,
    reader: &mut PageReader,
    start: &str,
    revision: i64,
) -> Result<Option<String>> {
    if let Some(blocks) = ranges(db, revision, &reader.filter.query, start) {
        return read_ranges(db, reader, blocks);
    }
    // The cursor points at the inclusive lookahead row. Paging::read has already
    // subtracted the consumed matches from skip, so apply the remainder only here.
    let mut stmt = db.prepare_cached(
        "SELECT data,path FROM tracks WHERE path IN (
             SELECT path FROM catalog_search WHERE path>=?1 AND instr(terms,?2)>0
             ORDER BY path LIMIT ?3 OFFSET ?4
         ) ORDER BY path",
    )?;
    let mut rows = stmt.query(params![
        start,
        reader.filter.query.as_bytes(),
        (PAGE_SIZE + 1) as i64,
        i64::try_from(reader.skip).unwrap_or(i64::MAX)
    ])?;
    while let Some(row) = rows.next()? {
        if reader.page.items.len() == PAGE_SIZE {
            reader.page.more = true;
            return Ok(Some(row.get(1)?));
        }
        if let Some(item) = track(row)? {
            reader.page.items.push(item);
        }
    }
    Ok(None)
}

fn read_ranges(
    db: &Connection,
    reader: &mut PageReader,
    blocks: Vec<(String, Option<String>)>,
) -> Result<Option<String>> {
    // All paths in the projection are TEXT, which SQLite orders before BLOBs.
    // An open upper bound can therefore use the empty BLOB as its sentinel.
    let mut find = db.prepare_cached(
        "SELECT path FROM catalog_search
         WHERE path>=?1 AND path<coalesce(?2,x'') AND instr(terms,?3)>0 ORDER BY path",
    )?;
    let mut get = db.prepare_cached("SELECT data FROM tracks WHERE path=?1")?;
    for (lower, upper) in blocks {
        let mut rows = find.query(params![lower, upper, reader.filter.query.as_bytes()])?;
        while let Some(row) = rows.next()? {
            if reader.skip > 0 {
                reader.skip -= 1;
                continue;
            }
            let path = row.get_ref(0)?.as_str()?;
            if reader.page.items.len() == PAGE_SIZE {
                reader.page.more = true;
                return Ok(Some(path.to_owned()));
            }
            if let Some(item) = get.query_row([path], track)? {
                reader.page.items.push(item);
            }
        }
    }
    Ok(None)
}

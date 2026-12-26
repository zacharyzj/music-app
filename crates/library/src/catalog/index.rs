use super::*;
use rusqlite::{Transaction, TransactionBehavior};

/// SQL offsets count raw rows, while the catalog skips unreadable JSON. A
/// single state row tracks when these counts agree, even across connections.
/// Existing catalogs are verified on demand, never during application startup.
///
/// unchecked = 0: all snapshots are readable
///             1: a reader has observed this revision, verification is pending
///             2: an unobserved change has already advanced the revision
pub(crate) fn install(db: &Connection) -> Result<()> {
    let installed: bool = db.query_row(
        "SELECT count(*)=3 FROM sqlite_schema WHERE type='trigger' AND tbl_name='tracks'
         AND name IN ('catalog_batch_insert','catalog_batch_update','catalog_batch_delete')",
        [],
        |row| row.get(0),
    )?;
    if installed {
        return Ok(());
    }

    // Upgrade the previous per-row triggers and install their replacements in
    // one transaction. Keep the existing revision, validation flag and any
    // unrelated triggers. Subsequent opens need no schema write lock.
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    for name in ["catalog_insert", "catalog_update", "catalog_delete"] {
        let legacy: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE type='trigger' AND tbl_name='tracks' AND name=?1
             AND instr(sql,'UPDATE catalog_state SET revision=revision+1')>0)",
            [name],
            |row| row.get(0),
        )?;
        if legacy {
            tx.execute_batch(&format!("DROP TRIGGER main.{name}"))?;
        }
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog_state AS
             SELECT 0 AS revision, EXISTS(SELECT 1 FROM tracks) AS unchecked;
         CREATE TRIGGER IF NOT EXISTS catalog_batch_insert AFTER INSERT ON tracks
         WHEN (SELECT unchecked<>2 FROM catalog_state) BEGIN
             UPDATE catalog_state SET revision=revision+1, unchecked=2;
         END;
         CREATE TRIGGER IF NOT EXISTS catalog_batch_update AFTER UPDATE ON tracks
         WHEN (SELECT unchecked<>2 FROM catalog_state) BEGIN
             UPDATE catalog_state SET revision=revision+1, unchecked=2;
         END;
         CREATE TRIGGER IF NOT EXISTS catalog_batch_delete AFTER DELETE ON tracks
         WHEN (SELECT unchecked<>2 FROM catalog_state) BEGIN
             UPDATE catalog_state SET revision=revision+1, unchecked=2;
         END;",
    )?;
    tx.commit()?;
    Ok(())
}

fn counters(db: &Connection) -> Result<(i64, i64)> {
    Ok(db
        .prepare_cached("SELECT revision, unchecked FROM catalog_state")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

pub(super) fn state(db: &Connection) -> Result<(i64, bool)> {
    let (revision, unchecked) = counters(db)?;
    Ok((revision, unchecked == 0))
}

/// Acknowledge external writes in the same snapshot as the read. Until the
/// acknowledgment commits, more writes could share this revision, so readers
/// that lose a race with a writer must neither reuse nor publish a cursor.
pub(super) fn page_state(db: &Connection) -> Result<(i64, bool, bool)> {
    let (revision, unchecked) = counters(db)?;
    if unchecked == 2
        && let Err(e) = db.execute("UPDATE catalog_state SET unchecked=1", [])
    {
        if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) {
            return Ok((revision, false, false));
        }
        return Err(e.into());
    }
    Ok((revision, unchecked == 0, true))
}

/// Only for track writes produced by serializing Item. Acquire the write lock
/// before reading any ID or validity flag so a concurrent scan cannot race a
/// download. Never upgrade a previously unverified catalog just by adding songs.
pub(crate) fn write_tracks(
    db: &mut Connection,
    batch: usize,
    write: impl FnOnce(&Transaction<'_>, &mut groups::Changes, &mut search::Changes) -> Result<()>,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (revision, verified) = state(&tx)?;
    let indexed = verified && super::search::current(&tx, revision)?;
    let mut groups = groups::Changes::new(indexed);
    let mut changes = search::Changes::new(&tx, revision, batch, indexed);
    write(&tx, &mut groups, &mut changes)?;
    tx.execute(
        "UPDATE catalog_state SET unchecked=?1 WHERE unchecked<>?1",
        [!verified],
    )?;
    if indexed {
        groups.finish(&tx)?;
        let next = state(&tx)?.0;
        super::search::publish(&tx, next)?;
        if next != revision {
            changes.finish(&tx, next);
        }
    }
    tx.commit()?;
    Ok(())
}

/// Only needed for pre-existing catalogs or writes outside write_tracks.
/// Let the normal row reader report SQL type errors at their actual positions.
pub(super) fn verify(db: &Connection) -> Result<bool> {
    let mut stmt = db.prepare("SELECT data FROM tracks")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if !matches!(track(row), Ok(Some(_))) {
            return Ok(false);
        }
    }
    // A concurrent writer may have made this read snapshot stale. It is still
    // safe to read this page, but the next jump will need to verify again.
    if let Err(e) = db.execute("UPDATE catalog_state SET unchecked=0", [])
        && e.sqlite_error_code() != Some(rusqlite::ErrorCode::DatabaseBusy)
    {
        return Err(e.into());
    }
    Ok(true)
}

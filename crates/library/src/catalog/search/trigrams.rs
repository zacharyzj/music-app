//! An optional inverted index over blocks of consecutive paths. Each hashed
//! three-byte sequence points to a bitmap of blocks that contain it. Collisions
//! only add candidates: instr() still checks the complete, literal query.
use super::*;

mod delta;
pub(crate) use delta::Changes;

#[cfg(test)]
mod tests;

// Bound the posting lists to 16 MiB even for very large or diverse catalogs.
// One bit per 64 tracks normally; larger catalogs use coarser blocks.
const HASH_BITS: u32 = 15;
const BUCKETS: usize = 1 << HASH_BITS;
// A reserved key contains a 4 KiB directory of which postings were published.
const DIRECTORY: i64 = -1;
const MAX_BLOCKS: usize = 4096;
const MIN_BLOCK_SIZE: usize = 64;
const MIN_TRACKS: usize = 2048;

pub(super) fn install(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog_trigrams(
             gram INTEGER PRIMARY KEY, bits BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS catalog_blocks(
             id INTEGER PRIMARY KEY, path TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS catalog_block_path ON catalog_blocks(path);
         CREATE TABLE IF NOT EXISTS catalog_trigram_changes(
             revision INTEGER PRIMARY KEY, entries INTEGER NOT NULL, previous BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS catalog_trigram_state(
             id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, blocks INTEGER NOT NULL
         );",
    )?;
    tx.commit()?;
    Ok(())
}

// Keep this mapping stable across processes and releases. A single Chinese
// character already supplies three bytes. No special handling of NUL is needed.
fn bucket(bytes: &[u8]) -> usize {
    let gram = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
    (gram.wrapping_mul(0x9e37_79b1) >> (32 - HASH_BITS)) as usize
}

fn pending(db: &Connection) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached(
            "SELECT c.revision FROM catalog_state c CROSS JOIN catalog_search_state s
             WHERE c.unchecked=0 AND c.revision=s.revision AND c.revision=s.group_revision
             AND NOT EXISTS(SELECT 1 FROM catalog_trigram_state WHERE revision=c.revision)",
        )?
        .query_row([], |r| r.get(0))
        .optional()?)
}

#[derive(Default)]
struct Index {
    paths: Vec<String>,
    postings: Vec<Vec<u8>>,
}

impl Index {
    fn build(db: &Connection, count: usize) -> Result<Self> {
        let block_size = count.div_ceil(MAX_BLOCKS).max(MIN_BLOCK_SIZE);
        let blocks = count.div_ceil(block_size);
        let width = blocks.div_ceil(8);
        let mut paths = Vec::with_capacity(blocks);
        let mut postings = vec![Vec::new(); BUCKETS];
        let mut path_bytes = 0;
        let mut stmt = db.prepare("SELECT path,terms FROM catalog_search ORDER BY path")?;
        let mut rows = stmt.query([])?;
        let mut i = 0usize;
        while let Some(row) = rows.next()? {
            if i.is_multiple_of(block_size) {
                // Leave the first interval open for future insertions.
                let path = if i == 0 {
                    ""
                } else {
                    row.get_ref(0)?.as_str()?
                };
                path_bytes += path.len();
                anyhow::ensure!(path_bytes <= 4 * 1024 * 1024, "oversized search paths");
                paths.push(path.to_owned());
            }
            let block = i / block_size;
            let mask = 1 << (block % 8);
            for gram in row.get_ref(1)?.as_blob()?.windows(3) {
                let bits = &mut postings[bucket(gram)];
                if bits.is_empty() {
                    bits.resize(width, 0);
                }
                bits[block / 8] |= mask;
            }
            i += 1;
        }
        Ok(Self { paths, postings })
    }

    fn publish(&self, db: &Connection, revision: i64) -> Result<()> {
        db.execute_batch("DELETE FROM catalog_trigrams; DELETE FROM catalog_blocks;")?;
        if self.paths.is_empty() {
            db.execute("DELETE FROM catalog_trigram_state", [])?;
            return Ok(());
        }
        let mut path = db.prepare("INSERT INTO catalog_blocks(id,path) VALUES(?1,?2)")?;
        for (id, first) in self.paths.iter().enumerate() {
            path.execute(params![id as i64, first])?;
        }
        let mut gram = db.prepare("INSERT INTO catalog_trigrams(gram,bits) VALUES(?1,?2)")?;
        let mut directory = [0u8; BUCKETS / 8];
        for (id, bits) in self.postings.iter().enumerate() {
            if !bits.is_empty() {
                directory[id / 8] |= 1 << (id % 8);
                gram.execute(params![id as i64, bits])?;
            }
        }
        gram.execute(params![DIRECTORY, directory.as_slice()])?;
        db.execute(
            "INSERT OR REPLACE INTO catalog_trigram_state(id,revision,blocks) VALUES(1,?1,?2)",
            params![revision, self.paths.len() as i64],
        )?;
        Ok(())
    }
}

pub(super) fn rebuild(db: &Connection) -> Result<()> {
    // Never keep a writer lock during the catalog scan. Concurrent downloads
    // supersede the snapshot; the next scan can prepare their revision.
    let snapshot = db.unchecked_transaction()?;
    let Some(revision) = pending(&snapshot)? else {
        return Ok(());
    };
    // A gap, legacy writer or unreadable journal means a full rebuild. Do not
    // count all tracks on the incremental path, even for a single download.
    if let Ok(Some(patch)) = delta::prepare(&snapshot, revision) {
        snapshot.commit()?;
        return publish_current(db, revision, |tx| patch.publish(tx, revision));
    }
    let count: i64 = snapshot.query_row("SELECT count(*) FROM catalog_search", [], |r| r.get(0))?;
    let count = usize::try_from(count)?;
    let index = if count < MIN_TRACKS {
        // Release stale paths if a large catalog has shrunk or been removed.
        let previous: bool = snapshot.query_row(
            "SELECT EXISTS(SELECT 1 FROM catalog_trigram_state)",
            [],
            |r| r.get(0),
        )?;
        if !previous {
            return Ok(());
        }
        Index::default()
    } else {
        Index::build(&snapshot, count)?
    };
    snapshot.commit()?;
    publish_current(db, revision, |tx| index.publish(tx, revision))
}

fn publish_current(
    db: &Connection,
    revision: i64,
    publish: impl FnOnce(&Connection) -> Result<()>,
) -> Result<()> {
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    if pending(&tx)? == Some(revision) {
        publish(&tx)?;
        tx.execute("DELETE FROM catalog_trigram_changes", [])?;
    }
    tx.commit()?;
    Ok(())
}

type PathRange = (String, Option<String>);

/// Ordered disjoint [lower, upper) intervals. None means to keep the existing
/// sequential query, while an empty list is a definitive miss.
pub(crate) fn ranges(
    db: &Connection,
    revision: i64,
    query: &str,
    start: &str,
) -> Option<Vec<PathRange>> {
    if query.len() < 3 {
        return None;
    }
    candidates(db, revision, query.as_bytes(), start)
        .ok()
        .flatten()
}

fn candidates(
    db: &Connection,
    revision: i64,
    query: &[u8],
    start: &str,
) -> Result<Option<Vec<PathRange>>> {
    let blocks: i64 = db
        .prepare_cached("SELECT blocks FROM catalog_trigram_state WHERE revision=?1")?
        .query_row([revision], |r| r.get(0))?;
    let blocks = usize::try_from(blocks)?;
    if !(1..=MAX_BLOCKS).contains(&blocks) {
        return Ok(None);
    }
    let mut hits = vec![0xff; blocks.div_ceil(8)];
    let mut lookup = db.prepare_cached("SELECT bits FROM catalog_trigrams WHERE gram=?1")?;
    // Sample long inputs to bound the number of SQLite lookups. Omitting a
    // gram only admits extra candidates, never removes an exact match.
    let stride = (query.len() - 2).div_ceil(32);
    for gram in query.windows(3).step_by(stride) {
        let id = bucket(gram);
        let mut rows = lookup.query([id as i64])?;
        let Some(row) = rows.next()? else {
            // A missing or damaged posting must not masquerade as zero hits.
            // A database predating the directory also falls back to instr().
            drop(rows);
            let directory: Vec<u8> = lookup.query_row([DIRECTORY], |r| r.get(0))?;
            let absent = directory.len() == BUCKETS / 8 && directory[id / 8] & (1 << (id % 8)) == 0;
            return Ok(absent.then(Vec::new));
        };
        let bits = row.get_ref(0)?.as_blob()?;
        if bits.len() != hits.len() {
            return Ok(None);
        }
        for (hit, &byte) in hits.iter_mut().zip(bits) {
            *hit &= byte;
        }
    }
    // Dense or highly fragmented candidates cost more seeks than a scan.
    let count: u32 = hits.iter().map(|byte| byte.count_ones()).sum();
    if count as usize * 3 > blocks {
        return Ok(None);
    }
    let mut path = db.prepare_cached("SELECT path FROM catalog_blocks WHERE id=?1")?;
    let mut boundary = |id: usize| path.query_row([id as i64], |r| r.get::<_, String>(0));
    let hit = |i: usize| hits[i / 8] & (1 << (i % 8)) != 0;
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < blocks {
        if !hit(i) {
            i += 1;
            continue;
        }
        let begin = i;
        while i < blocks && hit(i) {
            i += 1;
        }
        let upper = (i < blocks).then(|| boundary(i)).transpose()?;
        if upper.as_deref().is_some_and(|end| end <= start) {
            continue;
        }
        if ranges.len() >= 256 {
            return Ok(None);
        }
        let lower = boundary(begin)?;
        ranges.push((lower.as_str().max(start).to_owned(), upper));
    }
    Ok(Some(ranges))
}

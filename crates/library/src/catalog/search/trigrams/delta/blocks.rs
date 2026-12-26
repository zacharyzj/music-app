//! Block-level journal for batches too large to retain every old term.
//! Read each dirty interval and each old posting once. Unchanged intervals
//! never need their tracks decoded and unchanged postings are not rewritten.
use super::*;

fn boundaries(db: &Connection, count: usize) -> Result<Vec<String>> {
    anyhow::ensure!((1..=MAX_BLOCKS).contains(&count), "invalid block count");
    let mut paths = Vec::with_capacity(count);
    let mut bytes = 0;
    let mut stmt = db.prepare("SELECT id,path FROM catalog_blocks ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let path = row.get_ref(1)?.as_str()?;
        bytes += path.len();
        anyhow::ensure!(
            row.get::<_, i64>(0)? == paths.len() as i64
                && paths.len() < count
                && paths
                    .last()
                    .is_none_or(|previous: &String| previous.as_str() < path)
                && bytes <= 4 * 1024 * 1024,
            "invalid block boundary"
        );
        paths.push(path.to_owned());
    }
    anyhow::ensure!(paths.len() == count, "missing block boundaries");
    // Indexes created before incremental maintenance start at the first
    // actual path. Future insertions may sort before it.
    paths[0].clear();
    Ok(paths)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    version: u8,
    base: i64,
    blocks: usize,
    dirty: BTreeSet<usize>,
}

pub(super) struct Recorder {
    paths: Vec<String>,
    record: Record,
    last: usize,
}

impl Recorder {
    pub(super) fn new(db: &Connection, base: i64, blocks: usize) -> Result<Self> {
        Ok(Self {
            paths: boundaries(db, blocks)?,
            record: Record {
                version: 1,
                base,
                blocks,
                dirty: BTreeSet::new(),
            },
            last: 0,
        })
    }

    pub(super) fn record(&mut self, path: &str) -> bool {
        // Scans supply sorted updates but deletions can be in arbitrary order.
        if !self.record.dirty.is_empty()
            && self.paths[self.last].as_str() <= path
            && self
                .paths
                .get(self.last + 1)
                .is_none_or(|upper| path < upper.as_str())
        {
            return true;
        }
        self.last = self.paths.partition_point(|p| p.as_str() <= path) - 1;
        self.record.dirty.insert(self.last);
        self.record.dirty.len() * 4 <= self.paths.len()
    }

    pub(super) fn encode(self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&self.record)
    }
}

pub(super) fn extend(
    dirty: &mut BTreeSet<usize>,
    payload: &[u8],
    base: i64,
    blocks: usize,
) -> Result<()> {
    let record: Record = serde_json::from_slice(payload)?;
    anyhow::ensure!(
        record.version == 1
            && record.base == base
            && record.blocks == blocks
            && !record.dirty.is_empty()
            && record.dirty.last() < Some(&blocks),
        "incompatible block journal"
    );
    dirty.extend(record.dirty);
    Ok(())
}

pub(super) fn prepare<'a>(
    db: &Connection,
    base: i64,
    blocks: usize,
    mut dirty: BTreeSet<usize>,
    edits: impl Iterator<Item = &'a String>,
) -> Result<Option<Patch>> {
    let paths = boundaries(db, blocks)?;
    for path in edits {
        dirty.insert(paths.partition_point(|bound| bound <= path) - 1);
    }
    if dirty.len() * 4 > blocks {
        return Ok(None);
    }
    // With only block IDs we cannot tell whether this batch included deletes.
    let large: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM catalog_search LIMIT 1 OFFSET ?1)",
        [(MIN_TRACKS - 1) as i64],
        |r| r.get(0),
    )?;
    if !large {
        return Ok(None);
    }

    let mut mask = vec![0u8; blocks.div_ceil(8)];
    let mut fresh = vec![Vec::<u8>::new(); BUCKETS];
    let mut scan = db.prepare(
        "SELECT terms FROM catalog_search WHERE path>=?1 AND path<coalesce(?2,x'') ORDER BY path",
    )?;
    for block in dirty {
        let bit = 1 << (block % 8);
        mask[block / 8] |= bit;
        let mut rows = scan.query(params![paths[block], paths.get(block + 1)])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += 1;
            if count > MAX_BLOCK_ROWS {
                return Ok(None);
            }
            for gram in row.get_ref(0)?.as_blob()?.windows(3) {
                let bits = &mut fresh[bucket(gram)];
                if bits.is_empty() {
                    bits.resize(mask.len(), 0);
                }
                bits[block / 8] |= bit;
            }
        }
    }
    Ok(Some(merge(db, base, &mask, fresh)?))
}

fn merge(db: &Connection, base: i64, mask: &[u8], mut fresh: Vec<Vec<u8>>) -> Result<Patch> {
    let directory: Vec<u8> = db.query_row(
        "SELECT bits FROM catalog_trigrams WHERE gram=?1",
        [DIRECTORY],
        |r| r.get(0),
    )?;
    anyhow::ensure!(directory.len() == BUCKETS / 8, "invalid trigram directory");
    let mut unseen = directory.clone();
    let mut postings = BTreeMap::new();
    // Sparse edits often occupy only a few adjacent bytes of each posting.
    let selected: Vec<_> = mask
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, bits)| bits != 0)
        .collect();
    let mut stmt = db.prepare("SELECT gram,bits FROM catalog_trigrams WHERE gram>=0")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id = usize::try_from(row.get::<_, i64>(0)?)?;
        let old = row.get_ref(1)?.as_blob()?;
        let bit = 1 << (id % 8);
        anyhow::ensure!(
            id < BUCKETS && unseen[id / 8] & bit != 0 && old.len() == mask.len(),
            "invalid trigram posting"
        );
        unseen[id / 8] &= !bit;
        let new = std::mem::take(&mut fresh[id]);
        let mut updated = None;
        for &(offset, clear) in &selected {
            let byte = (old[offset] & !clear) | new.get(offset).copied().unwrap_or(0);
            if byte != old[offset] {
                updated.get_or_insert_with(|| old.to_vec())[offset] = byte;
            }
        }
        if let Some(bits) = updated {
            postings.insert(id, bits);
        }
    }
    anyhow::ensure!(unseen.iter().all(|&b| b == 0), "missing trigram postings");
    // Only grams that did not occur in the old catalog remain.
    postings.extend(
        fresh
            .into_iter()
            .enumerate()
            .filter(|(_, bits)| !bits.is_empty()),
    );
    Ok(Patch {
        base,
        directory,
        postings,
    })
}

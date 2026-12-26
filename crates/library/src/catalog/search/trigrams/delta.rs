//! Small edits retain their pre-edit terms. Larger batches mark whole path
//! intervals. A missing revision always forces a full rebuild.
use super::*;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

mod blocks;

const MAX_EDITS: usize = 256;
const MAX_REVISIONS: i64 = 1024;
const MAX_BYTES: usize = 1024 * 1024;
// Distribute up to ~16 million tracks before even a balanced catalog would
// exceed this per-block scan bound. Ordinary blocks contain 64 tracks.
pub(super) const MAX_BLOCK_ROWS: usize = 4096;

type Edit = (String, Vec<u8>);

#[derive(Default)]
pub(crate) struct Changes {
    edits: Vec<Edit>,
    bulk: Option<blocks::Recorder>,
    budget: usize,
    bytes: usize,
}

impl Changes {
    pub(crate) fn new(db: &Connection, revision: i64, batch: usize, indexed: bool) -> Self {
        if !indexed {
            return Self::default();
        }
        // No journal for initial scans or a broken revision chain.
        let state = db.query_row(
            "SELECT t.revision,t.blocks,
                    coalesce((SELECT sum(length(previous)) FROM catalog_trigram_changes
                                WHERE revision>t.revision),0)
             FROM catalog_trigram_state t
             WHERE (t.revision=?1 OR EXISTS(SELECT 1 FROM catalog_trigram_changes WHERE revision=?1))
             AND t.revision BETWEEN ?1-?2+1 AND ?1",
            params![revision, MAX_REVISIONS],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        );
        let Ok((base, blocks, used)) = state else {
            return Self::default();
        };
        let budget = MAX_BYTES.saturating_sub(used as usize);
        let bulk = if batch > MAX_EDITS && budget != 0 {
            let Ok(recorder) = blocks::Recorder::new(db, base, blocks as usize) else {
                return Self::default();
            };
            Some(recorder)
        } else {
            None
        };
        Self {
            bulk,
            budget,
            ..Self::default()
        }
    }

    /// Called only after the track changed, before its search projection does.
    pub(crate) fn before(&mut self, db: &Connection, path: &str) {
        if self.budget == 0 {
            return;
        }
        if let Some(bulk) = &mut self.bulk {
            if !bulk.record(path) {
                self.budget = 0;
            }
            return;
        }
        let old = db
            .prepare_cached("SELECT terms FROM catalog_search WHERE path=?1")
            .and_then(|mut stmt| {
                stmt.query_row([path], |r| r.get::<_, Vec<u8>>(0))
                    .optional()
            });
        match old {
            Ok(terms) => {
                let terms = terms.unwrap_or_default();
                self.bytes += path.len() + terms.len();
                if self.bytes > self.budget || self.edits.len() >= MAX_EDITS {
                    self.budget = 0;
                } else {
                    self.edits.push((path.to_owned(), terms));
                }
            }
            Err(_) => self.budget = 0,
        }
    }

    pub(crate) fn finish(self, db: &Connection, revision: i64) {
        if self.budget == 0 {
            return;
        }
        // An object with entries=0 is unambiguously distinct from the old
        // nonempty array of edits. Older readers will request a full rebuild.
        let encoded = match self.bulk {
            Some(bulk) => bulk.encode(),
            None if !self.edits.is_empty() => serde_json::to_vec(&self.edits),
            None => return,
        };
        // One statement shares the track transaction. A failed optional write
        // leaves a gap, so it cannot publish a partial delta or reject a download.
        if let Ok(previous) = encoded
            && previous.len() <= self.budget
            && let Err(error) = db.execute(
                "INSERT INTO catalog_trigram_changes(revision,entries,previous) VALUES(?1,?2,?3)",
                params![revision, self.edits.len() as i64, previous],
            )
        {
            eprintln!("Cannot record optional search changes: {error:#}");
        }
    }
}

type Mask = [u8; BUCKETS / 8];

fn include(mask: &mut Mask, terms: &[u8]) {
    for gram in terms.windows(3) {
        let id = bucket(gram);
        mask[id / 8] |= 1 << (id % 8);
    }
}

pub(super) struct Patch {
    base: i64,
    directory: Vec<u8>,
    postings: BTreeMap<usize, Vec<u8>>,
}

#[derive(Default)]
struct Journal {
    edits: BTreeMap<String, Vec<u8>>,
    dirty: BTreeSet<usize>,
}

fn read_changes(
    db: &Connection,
    base: i64,
    revision: i64,
    blocks: usize,
) -> Result<Option<Journal>> {
    let mut stmt = db.prepare(
        "SELECT revision,entries,previous FROM catalog_trigram_changes
         WHERE revision>?1 ORDER BY revision",
    )?;
    let mut rows = stmt.query([base])?;
    let mut journal = Journal::default();
    let mut expected = base;
    let mut remaining = MAX_BYTES;
    while let Some(row) = rows.next()? {
        expected = expected.saturating_add(1);
        if row.get::<_, i64>(0)? != expected {
            return Ok(None);
        }
        let payload = row.get_ref(2)?.as_blob()?;
        if payload.len() > remaining {
            return Ok(None);
        }
        remaining -= payload.len();
        let entries = row.get::<_, i64>(1)?;
        if entries == 0 {
            blocks::extend(&mut journal.dirty, payload, base, blocks)?;
            continue;
        }
        let edits: Vec<Edit> = serde_json::from_slice(payload)?;
        if edits.len() > MAX_EDITS || edits.len() as i64 != entries {
            return Ok(None);
        }
        for (path, terms) in edits {
            // Multiple scans may touch this path. Only the first before-image
            // corresponds to the currently published bitmap.
            journal.edits.entry(path).or_insert(terms);
        }
    }
    Ok((expected == revision).then_some(journal))
}

pub(super) fn prepare(db: &Connection, revision: i64) -> Result<Option<Patch>> {
    let Some((base, blocks)) = db
        .query_row(
            "SELECT revision,blocks FROM catalog_trigram_state",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let blocks = usize::try_from(blocks)?;
    if !(1..=MAX_BLOCKS).contains(&blocks)
        || base < 0
        || revision <= base
        || revision - base > MAX_REVISIONS
    {
        return Ok(None);
    }
    let Some(Journal {
        edits: changed,
        dirty,
    }) = read_changes(db, base, revision, blocks)?
    else {
        return Ok(None);
    };
    if !dirty.is_empty() || changed.len() > MAX_EDITS {
        return blocks::prepare(db, base, blocks, dirty, changed.keys());
    }
    let mut locate =
        db.prepare("SELECT id FROM catalog_blocks WHERE path<=?1 ORDER BY path DESC LIMIT 1")?;
    let mut affected = BTreeMap::<usize, Vec<&[u8]>>::new();
    for (path, terms) in &changed {
        let block = locate
            .query_row([path], |r| r.get::<_, i64>(0))
            .optional()?
            .unwrap_or(0);
        let block = usize::try_from(block)?;
        if block >= blocks {
            return Ok(None);
        }
        affected.entry(block).or_default().push(terms);
    }
    if affected.len() * 4 > blocks {
        return Ok(None);
    }
    let mut lookup = db.prepare("SELECT bits FROM catalog_trigrams WHERE gram=?1")?;
    let directory: Vec<u8> = lookup.query_row([DIRECTORY], |r| r.get(0))?;
    if directory.len() != BUCKETS / 8 {
        return Ok(None);
    }
    let mut patch = Patch {
        base,
        directory,
        postings: BTreeMap::new(),
    };
    let mut boundary = db.prepare("SELECT path FROM catalog_blocks WHERE id=?1")?;
    let mut scan = db.prepare(
        "SELECT path,terms FROM catalog_search
         WHERE path>=?1 AND path<coalesce(?2,x'') ORDER BY path",
    )?;
    let mut present = 0;
    for (block, old) in affected {
        // The first and last intervals are open on their outer edges. Internal
        // boundaries stay valid even when their original tracks disappear.
        let mut path = |id: usize| boundary.query_row([id as i64], |r| r.get::<_, String>(0));
        let lower = if block == 0 {
            String::new()
        } else {
            path(block)?
        };
        let upper = (block + 1 < blocks).then(|| path(block + 1)).transpose()?;
        let mut before = [0; BUCKETS / 8];
        let mut after = [0; BUCKETS / 8];
        for terms in old {
            include(&mut before, terms);
        }
        let mut rows = scan.query(params![lower, upper])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += 1;
            if count > MAX_BLOCK_ROWS {
                return Ok(None); // rebalance a growing tail or crowded interval
            }
            let terms = row.get_ref(1)?.as_blob()?;
            include(&mut after, terms);
            if changed.contains_key(row.get_ref(0)?.as_str()?) {
                present += 1;
            } else {
                include(&mut before, terms);
            }
        }
        patch.merge(&mut lookup, blocks, block, &before, &after)?;
    }
    if present < changed.len() {
        // Only removals can cross the small-catalog cutoff. Bound this check
        // to MIN_TRACKS rows regardless of the size of the remaining library.
        let large: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM catalog_search LIMIT 1 OFFSET ?1)",
            [(MIN_TRACKS - 1) as i64],
            |r| r.get(0),
        )?;
        if !large {
            return Ok(None);
        }
    }
    Ok(Some(patch))
}

impl Patch {
    // A block bit changes only when a gram's first occurrence is added or its
    // last one disappears. A posting shared by several dirty blocks is read once.
    fn merge(
        &mut self,
        lookup: &mut rusqlite::Statement<'_>,
        blocks: usize,
        block: usize,
        before: &Mask,
        after: &Mask,
    ) -> Result<()> {
        for (i, (&a, &b)) in before.iter().zip(after).enumerate() {
            let mut diff = a ^ b;
            while diff != 0 {
                let bit = diff.trailing_zeros() as usize;
                let id = 8 * i + bit;
                let bits = match self.postings.entry(id) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let width = blocks.div_ceil(8);
                        let saved: Option<Vec<u8>> =
                            lookup.query_row([id as i64], |r| r.get(0)).optional()?;
                        let listed = self.directory[i] & (1 << bit) != 0;
                        anyhow::ensure!(
                            listed == saved.is_some()
                                && saved.as_ref().is_none_or(|v| v.len() == width),
                            "inconsistent trigram directory"
                        );
                        entry.insert(saved.unwrap_or_else(|| vec![0; width]))
                    }
                };
                let mask = 1 << (block % 8);
                anyhow::ensure!(
                    (bits[block / 8] & mask != 0) == (a & (1 << bit) != 0),
                    "inconsistent trigram posting"
                );
                bits[block / 8] ^= mask;
                diff &= diff - 1;
            }
        }
        Ok(())
    }

    pub(super) fn publish(mut self, db: &Connection, revision: i64) -> Result<()> {
        let mut save =
            db.prepare("INSERT OR REPLACE INTO catalog_trigrams(gram,bits) VALUES(?1,?2)")?;
        let mut remove = db.prepare("DELETE FROM catalog_trigrams WHERE gram=?1")?;
        let mut changed = false;
        for (id, bits) in self.postings {
            let mask = 1 << (id % 8);
            let byte = &mut self.directory[id / 8];
            let old = *byte;
            if bits.iter().all(|&b| b == 0) {
                remove.execute([id as i64])?;
                *byte &= !mask;
            } else {
                save.execute(params![id as i64, bits])?;
                *byte |= mask;
            }
            changed |= old != *byte;
        }
        if changed {
            save.execute(params![DIRECTORY, self.directory])?;
        }
        db.execute(
            "UPDATE catalog_blocks SET path='' WHERE id=0 AND path<>''",
            [],
        )?;
        let updated = db.execute(
            "UPDATE catalog_trigram_state SET revision=?1 WHERE revision=?2",
            params![revision, self.base],
        )?;
        anyhow::ensure!(updated == 1, "stale search index");
        Ok(())
    }
}

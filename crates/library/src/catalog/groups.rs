use super::*;
use std::collections::HashMap;

#[cfg(test)]
mod tests;

// Bound both the batch of additions and the set of lost representatives.
const MAX_PENDING: usize = 8192;

#[derive(Default)]
struct Retired {
    start: Option<String>,
    artists: HashSet<String>,
    albums: HashSet<String>,
}

impl Retired {
    fn count(&self) -> usize {
        self.artists.len() + self.albums.len()
    }
}

/// Store only the earliest path per group. Coalesce additions and find
/// replacements from the final transaction snapshot, after all track changes.
#[derive(Default)]
pub(crate) struct Changes {
    active: bool,
    retired: Retired,
    artists: HashMap<String, String>,
    albums: HashMap<String, String>,
}

impl Changes {
    pub(super) fn new(active: bool) -> Self {
        Self {
            active,
            ..Default::default()
        }
    }

    pub(crate) fn record(
        &mut self,
        db: &Connection,
        path: &str,
        item: &Item,
        existing: bool,
    ) -> Result<()> {
        self.record_names(db, path, &item.artist, &item.album, existing)
    }

    pub(crate) fn record_names(
        &mut self,
        db: &Connection,
        path: &str,
        artist: &str,
        album: &str,
        existing: bool,
    ) -> Result<()> {
        if !self.active || self.retired.count() >= MAX_PENDING {
            return Ok(());
        }
        let album = album_key(artist, album);
        if existing {
            self.retire(db, path, Some(artist), Some(&album))?;
        }
        self.remember(db, path, artist, &album)
    }

    pub(crate) fn remove(&mut self, db: &Connection, path: &str) -> Result<()> {
        if self.active && self.retired.count() < MAX_PENDING {
            self.retire(db, path, None, None)?;
        }
        Ok(())
    }

    fn retire(
        &mut self,
        db: &Connection,
        path: &str,
        artist: Option<&str>,
        album: Option<&str>,
    ) -> Result<()> {
        // Free the path immediately so swapping two groups cannot collide on
        // (kind,path). NULL denotes deletion and matches every non-null name.
        let mut delete = db.prepare_cached(
            "DELETE FROM catalog_groups WHERE
                 (kind='artist' AND path=?1 AND name IS NOT ?2) OR
                 (kind='album' AND path=?1 AND name IS NOT ?3)
             RETURNING kind,name",
        )?;
        let mut rows = delete.query(params![path, artist, album])?;
        while let Some(row) = rows.next()? {
            let names = if row.get_ref(0)?.as_str()? == "artist" {
                &mut self.retired.artists
            } else {
                &mut self.retired.albums
            };
            names.insert(row.get(1)?);
            if self
                .retired
                .start
                .as_deref()
                .is_none_or(|first| path < first)
            {
                self.retired.start = Some(path.to_owned());
            }
        }
        Ok(())
    }

    fn nominate(map: &mut HashMap<String, String>, name: &str, path: &str) {
        if map.get(name).is_none_or(|first| path < first.as_str()) {
            map.insert(name.to_owned(), path.to_owned());
        }
    }

    fn remember(&mut self, db: &Connection, path: &str, artist: &str, album: &str) -> Result<()> {
        Self::nominate(&mut self.artists, artist, path);
        Self::nominate(&mut self.albums, album, path);
        if self.artists.len() + self.albums.len() >= MAX_PENDING {
            self.flush(db)?;
        }
        Ok(())
    }

    fn flush(&mut self, db: &Connection) -> Result<()> {
        if self.artists.is_empty() && self.albums.is_empty() {
            return Ok(());
        }
        let mut upsert = db.prepare_cached(
            "INSERT INTO catalog_groups(kind,path,name) VALUES(?1,?2,?3)
             ON CONFLICT(kind,name) DO UPDATE SET path=excluded.path
             WHERE excluded.path<catalog_groups.path",
        )?;
        for (kind, map) in [("artist", &mut self.artists), ("album", &mut self.albums)] {
            let mut ordered: Vec<_> = map.drain().collect();
            ordered.sort_unstable_by(|a, b| a.1.cmp(&b.1));
            for (name, path) in ordered {
                upsert.execute(params![kind, path, name])?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self, db: &Connection) -> Result<()> {
        if let Some(start) = self.retired.start.take() {
            self.replace(db, &start)?;
        }
        self.flush(db)
    }

    fn replace(&mut self, db: &Connection, start: &str) -> Result<()> {
        // Only mass removals need a complete rebuild. Otherwise earlier paths
        // cannot be successors, and a new earlier member is already pending.
        let all = self.retired.count() >= MAX_PENDING;
        if all {
            self.artists.clear();
            self.albums.clear();
            db.execute("DELETE FROM catalog_groups", [])?;
        }
        let mut stmt = db
            .prepare("SELECT path,artist,album FROM catalog_search WHERE path>=?1 ORDER BY path")?;
        let mut rows = stmt.query([if all { "" } else { start }])?;
        while let Some(row) = rows.next()? {
            let path = row.get_ref(0)?.as_str()?;
            let artist = row.get_ref(1)?.as_str()?;
            let album = row.get_ref(2)?.as_str()?;
            if all {
                self.remember(db, path, artist, &album_key(artist, album))?;
                continue;
            }
            // A retagged member can be later than an unchanged successor.
            if self.retired.artists.remove(artist) {
                Self::nominate(&mut self.artists, artist, path);
            }
            if !self.retired.albums.is_empty()
                && let Some(name) = self.retired.albums.take(&album_key(artist, album))
            {
                Self::nominate(&mut self.albums, &name, path);
            }
            if self.retired.count() == 0 {
                break;
            }
        }
        Ok(())
    }
}

pub(super) fn read(
    db: &Connection,
    reader: &mut PageReader,
    start: &str,
) -> Result<Option<String>> {
    let mut stmt = db.prepare_cached(
        "SELECT t.data,g.path,g.name FROM (
             SELECT path,name FROM catalog_groups WHERE kind=?1 AND path>=?2
             ORDER BY path LIMIT ?3 OFFSET ?4
         ) AS g JOIN tracks t ON t.path=g.path ORDER BY g.path",
    )?;
    let kind = &reader.filter.kind;
    let mut rows = stmt.query(params![
        kind,
        start,
        (PAGE_SIZE + 1) as i64,
        i64::try_from(reader.skip).unwrap_or(i64::MAX)
    ])?;
    while let Some(row) = rows.next()? {
        if reader.page.items.len() == PAGE_SIZE {
            reader.page.more = true;
            return Ok(Some(row.get(1)?));
        }
        if let Some(item) = track(row)? {
            reader.page.items.push(grouped(item, kind, row.get(2)?));
        }
    }
    Ok(None)
}

/// Filtering changes which track represents each group. Walk only matching
/// keys in path order and fetch full metadata just for the requested page.
pub(super) fn read_filtered(
    db: &Connection,
    reader: &mut PageReader,
    start: &str,
    revision: i64,
) -> Result<Option<String>> {
    let blocks = search::ranges(db, revision, &reader.filter.query, start)
        .unwrap_or_else(|| vec![(start.to_owned(), None)]);
    let mut stmt = db.prepare_cached(
        "SELECT path,artist,album FROM catalog_search
         WHERE path>=?1 AND path<coalesce(?2,x'') AND instr(terms,?3)>0 ORDER BY path",
    )?;
    let mut get = db.prepare_cached("SELECT data FROM tracks WHERE path=?1")?;
    let kind = &reader.filter.kind;
    for (lower, upper) in blocks {
        let mut rows = stmt.query(params![lower, upper, reader.filter.query.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let artist = row.get_ref(1)?.as_str()?;
            let id = if kind == "album" {
                album_key(artist, row.get_ref(2)?.as_str()?)
            } else {
                artist.to_owned()
            };
            if reader.seen.ids.contains(&id) {
                continue;
            }
            let path = row.get_ref(0)?.as_str()?;
            if reader.page.items.len() == PAGE_SIZE {
                reader.page.more = true;
                return Ok(Some(path.to_owned()));
            }
            if reader.skip > 0 {
                reader.skip -= 1;
            } else if let Some(item) = get.query_row([path], track)? {
                reader.page.items.push(grouped(item, kind, id.clone()));
            }
            reader.seen.bytes += id.len();
            reader.seen.ids.insert(id);
        }
    }
    Ok(None)
}

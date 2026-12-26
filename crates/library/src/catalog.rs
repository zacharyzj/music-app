pub(crate) mod groups;
mod index;
pub(crate) mod search;
#[cfg(test)]
mod tests;

use super::*;
pub(super) use index::write_tracks;
use rusqlite::Row;
use search::matches_query;
use std::collections::HashSet;

pub const PAGE_SIZE: usize = 100;
const TRACKS: &str = "SELECT data FROM tracks ORDER BY path";
const PLAYLISTS: &str = "SELECT id,name FROM playlists ORDER BY name,id";

pub(super) fn install(db: &Connection) -> Result<()> {
    index::install(db)?;
    search::install(db)
}

fn track(row: &Row<'_>) -> rusqlite::Result<Option<Item>> {
    // Keep browsing usable if an old snapshot is unreadable, but propagate SQL errors.
    Ok(serde_json::from_str(row.get_ref(0)?.as_str()?).ok())
}

fn playlist(row: &Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        key: ResourceKey {
            source: "local".into(),
            id: row.get(0)?,
        },
        title: row.get(1)?,
        kind: "playlist".into(),
        ..Default::default()
    })
}

impl Library {
    pub fn tracks(&self) -> Result<Vec<Item>> {
        let mut stmt = self.db.prepare_cached(TRACKS)?;
        Ok(stmt
            .query_map([], track)?
            .filter_map(Result::transpose)
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn playlist_choices(&self) -> Result<Vec<Item>> {
        let mut stmt = self.db.prepare_cached(PLAYLISTS)?;
        Ok(stmt
            .query_map([], playlist)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn catalog_page(&mut self, op: &str, args: &Value) -> Result<Page> {
        let mut reader = PageReader::new(op, args);
        if op == "playlists" || (op == "search" && args["kind"] == "playlist") {
            reader.page.title = "本地歌单".into();
            let mut stmt = self.db.prepare_cached(PLAYLISTS)?;
            return reader.collect(stmt.query_map([], playlist)?);
        }
        match op {
            "playlist" => {
                let (name, tracks) = self.playlist_items(&reader.filter.id)?;
                reader.page.title = name;
                reader.collect(tracks.into_iter().map(Ok))
            }
            "liked" => {
                reader.page.title = "喜欢的歌曲".into();
                reader.collect(self.liked_items()?.into_iter().map(Ok))
            }
            "home" | "library" | "search" | "artist" | "album" => {
                if op == "album" || !self.db.is_autocommit() {
                    // Never cache a cursor from a transaction the caller may roll back.
                    let mut stmt = self.db.prepare_cached(TRACKS)?;
                    reader.collect(stmt.query_map([], track)?.filter_map(Result::transpose))
                } else {
                    self.catalog.read(&self.db, reader)
                }
            }
            _ => anyhow::bail!("不支持此本地操作"),
        }
    }
}

#[derive(PartialEq)]
struct Filter {
    op: String,
    id: String,
    kind: String,
    query: String,
}

struct Cursor {
    revision: i64,
    filter: Filter,
    offset: u64,
    path: String,
    seen: Groups,
    representatives: bool,
}

#[derive(Default)]
struct Groups {
    ids: HashSet<String>,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct Paging {
    cursor: Option<Cursor>,
    invalid_revision: Option<i64>,
}

impl Paging {
    fn read(&mut self, db: &Connection, mut reader: PageReader) -> Result<Page> {
        // Revision, validation and page rows must all refer to the same WAL snapshot.
        let tx = db.unchecked_transaction()?;
        let (revision, mut valid, cacheable) = index::page_state(&tx)?;
        let grouped = matches!(reader.filter.kind.as_str(), "album" | "artist")
            && reader.filter.op != "artist";
        let indexed = cacheable
            && valid
            && (grouped || (reader.filter.op == "search" && !reader.filter.query.is_empty()))
            && search::current(&tx, revision)?;
        let representatives = indexed && grouped && reader.filter.query.is_empty();
        let mut start = String::new();
        if let Some(cursor) = self.cursor.take()
            && cacheable
            && cursor.revision == revision
            && cursor.representatives == representatives
            && cursor.filter == reader.filter
            && cursor.offset <= reader.skip
        {
            reader.skip -= cursor.offset;
            reader.seen = cursor.seen;
            start = cursor.path;
        }
        let mut offset = 0;
        let mut invalid = false;
        if reader.skip > 0 && reader.unfiltered() {
            if cacheable
                && !valid
                && reader.skip >= PAGE_SIZE as u64
                && self.invalid_revision != Some(revision)
            {
                valid = index::verify(&tx)?;
                invalid = !valid;
            }
            if valid {
                offset = i64::try_from(reader.skip).unwrap_or(i64::MAX);
                reader.skip = 0;
            }
        }
        let path = if representatives {
            groups::read(&tx, &mut reader, &start)?
        } else if indexed && grouped {
            groups::read_filtered(&tx, &mut reader, &start, revision)?
        } else if indexed && reader.filter.kind == "track" {
            search::read(&tx, &mut reader, &start, revision)?
        } else {
            reader.read_tracks(&tx, &start, offset, valid)?
        };
        tx.commit()?;
        // A failed read can roll back acknowledgment of the revision.
        if invalid {
            self.invalid_revision = Some(revision);
        }
        if let Some(path) = path
            && cacheable
            && reader.can_cache()
        {
            self.cursor = Some(Cursor {
                revision,
                filter: reader.filter,
                offset: reader.page.offset + reader.page.items.len() as u64,
                path,
                seen: reader.seen,
                representatives,
            });
        }
        Ok(reader.page)
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct FilterFields {
    kind: String,
    title: String,
    artist: String,
    album: String,
    search_aliases: Vec<String>,
}

/// Project only rows that will be discarded. Use this after full Item validation
/// so malformed snapshots cannot change offsets. Non-object encodings still
/// require the original Item layout.
fn filter_track(row: &Row<'_>) -> rusqlite::Result<Option<Item>> {
    let data = row.get_ref(0)?.as_str()?;
    if data.starts_with('{')
        && let Ok(fields) = serde_json::from_str::<FilterFields>(data)
    {
        Ok(Some(Item {
            kind: fields.kind,
            title: fields.title,
            artist: fields.artist,
            album: fields.album,
            search_aliases: fields.search_aliases,
            ..Default::default()
        }))
    } else {
        track(row)
    }
}

struct PageReader {
    filter: Filter,
    page: Page,
    skip: u64,
    seen: Groups,
}

impl PageReader {
    fn new(op: &str, args: &Value) -> Self {
        let id = args["id"].as_str().unwrap_or_default();
        let title = match op {
            "artist" => id.into(),
            "album" => String::new(),
            _ => "本地音乐".into(),
        };
        let (query, kind) = if op == "playlists" {
            (String::new(), "playlist")
        } else {
            (
                args["query"].as_str().unwrap_or_default().to_lowercase(),
                args["kind"].as_str().unwrap_or("track"),
            )
        };
        let offset = args["offset"].as_u64().unwrap_or_default();
        Self {
            filter: Filter {
                op: op.into(),
                id: id.into(),
                kind: kind.into(),
                query,
            },
            page: Page {
                title,
                offset,
                ..Default::default()
            },
            skip: offset,
            seen: Groups::default(),
        }
    }

    fn unfiltered(&self) -> bool {
        self.filter.op != "artist"
            && self.filter.query.is_empty()
            && !matches!(self.filter.kind.as_str(), "album" | "artist")
    }

    fn can_cache(&self) -> bool {
        // Keep only one forward cursor. Very large group sets are request-local.
        self.seen.ids.len() <= 32_768 && self.seen.bytes <= 2 * 1024 * 1024
    }

    fn read_tracks(
        &mut self,
        db: &Connection,
        start: &str,
        offset: i64,
        verified: bool,
    ) -> Result<Option<String>> {
        // Resolve the starting path in the covering UNIQUE index. Only the
        // page reader needs table rows, even for a large non-contiguous jump.
        let mut stmt = db.prepare_cached(
            "SELECT data,path FROM tracks WHERE path >= (
                 SELECT path FROM tracks WHERE path>=?1 ORDER BY path LIMIT 1 OFFSET ?2
             ) ORDER BY path",
        )?;
        let mut rows = stmt.query(params![start, offset])?;
        while let Some(row) = rows.next()? {
            let item = if verified && self.skip > 0 {
                filter_track(row)?
            } else {
                track(row)?
            };
            if let Some(item) = item
                && self.push(item)
            {
                return Ok(row.get_ref(1)?.as_str().ok().map(str::to_owned));
            }
        }
        Ok(None)
    }

    fn collect(mut self, rows: impl IntoIterator<Item = rusqlite::Result<Item>>) -> Result<Page> {
        for row in rows {
            if self.push(row?) {
                break;
            }
        }
        Ok(self.page)
    }

    /// Returns true on the first visible entry beyond the requested page.
    fn push(&mut self, item: Item) -> bool {
        let Filter {
            op,
            id,
            kind,
            query,
        } = &self.filter;
        match op.as_str() {
            "artist" if item.artist != *id => return false,
            "album" if album_id(&item) != *id => return false,
            "album" if self.page.title.is_empty() => self.page.title.clone_from(&item.album),
            _ => {}
        }
        if !matches_query(&item, query) {
            return false;
        }
        let group = match kind.as_str() {
            "album" => Some(album_id(&item)),
            "artist" => Some(item.artist.clone()),
            _ => None,
        };
        if group
            .as_ref()
            .is_some_and(|key| self.seen.ids.contains(key))
        {
            return false;
        }
        // Offsets count visible entries. Albums and saved lists require complete queues.
        if self.page.items.len() == PAGE_SIZE
            && !matches!(op.as_str(), "album" | "playlist" | "liked")
        {
            self.page.more = true;
            return true;
        }
        if let Some(id) = group {
            self.seen.bytes += id.len();
            if self.skip == 0 {
                self.page.items.push(grouped(item, kind, id.clone()));
            }
            self.seen.ids.insert(id);
        } else if self.skip == 0 {
            self.page.items.push(item);
        }
        self.skip = self.skip.saturating_sub(1);
        false
    }
}

fn album_id(item: &Item) -> String {
    album_key(&item.artist, &item.album)
}

fn album_key(artist: &str, album: &str) -> String {
    format!("{artist}\u{1f}{album}")
}

fn grouped(item: Item, kind: &str, id: String) -> Item {
    Item {
        key: ResourceKey {
            source: "local".into(),
            id,
        },
        kind: kind.into(),
        title: if kind == "album" {
            item.album
        } else {
            item.artist
        },
        subtitle: item.subtitle,
        cover: item.cover,
        ..Default::default()
    }
}

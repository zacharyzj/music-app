use super::*;

fn populate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<609)
         INSERT INTO tracks SELECT i,printf('%04d',i),'root','',
             json_object('title',cast(i AS TEXT),'artist',printf('A%d',i/2),
                         'album',printf('B%d',i/2),'search_aliases',
                         json_array(CASE WHEN i%2=0 THEN 'ÄBC' ELSE 'other' END)) FROM n;",
    )?;
    Ok(())
}

#[test]
fn previous_triggers_are_upgraded_without_resetting_state_or_removing_custom_triggers() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let legacy = Connection::open(dir.path().join("library.sqlite"))?;
    legacy.execute_batch(
        "CREATE TABLE tracks(id TEXT PRIMARY KEY,path TEXT UNIQUE NOT NULL,
             root TEXT NOT NULL,stamp TEXT NOT NULL,data TEXT NOT NULL);
         CREATE TABLE catalog_state AS SELECT 42 AS revision, 1 AS unchecked;
         CREATE TRIGGER catalog_insert AFTER INSERT ON tracks BEGIN
             UPDATE catalog_state SET revision=revision+1, unchecked=1;
         END;
         CREATE TRIGGER catalog_update AFTER UPDATE ON tracks BEGIN
             UPDATE catalog_state SET revision=revision+1, unchecked=1;
         END;
         CREATE TRIGGER catalog_delete AFTER DELETE ON tracks BEGIN
             UPDATE catalog_state SET revision=revision+1;
         END;
         CREATE TABLE audit(id TEXT);
         CREATE TRIGGER custom_audit AFTER DELETE ON tracks BEGIN
             INSERT INTO audit VALUES(OLD.id);
         END;",
    )?;
    let lib = Library::open(dir.path())?;
    assert_eq!(index::state(&lib.db)?, (42, false));
    populate(&legacy)?;
    assert_eq!(index::page_state(&lib.db)?, (43, false, true));
    legacy.execute("UPDATE tracks SET stamp='new'", [])?;
    assert_eq!(index::page_state(&lib.db)?, (44, false, true));
    legacy.execute("DELETE FROM tracks", [])?;
    assert_eq!(index::page_state(&lib.db)?, (45, false, true));
    let deleted: i64 = legacy.query_row("SELECT count(*) FROM audit", [], |r| r.get(0))?;
    assert_eq!(deleted, 610);
    Ok(())
}

#[test]
fn bulk_writes_advance_one_revision_until_a_reader_observes_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut reader = Library::open(dir.path())?;
    let writer = Library::open(dir.path())?;
    let first = index::state(&reader.db)?.0;
    populate(&writer.db)?;
    assert_eq!(index::state(&reader.db)?, (first + 1, false));
    reader.catalog_page("library", &json!({}))?;
    writer.db.execute_batch(
        "CREATE TEMP TABLE audit(id TEXT);
         CREATE TEMP TRIGGER audit_track AFTER DELETE ON main.tracks BEGIN
             INSERT INTO audit VALUES(OLD.id);
         END;
         UPDATE tracks SET stamp='new';
         DELETE FROM tracks WHERE id IN ('0','1');",
    )?;
    assert_eq!(index::state(&reader.db)?, (first + 2, false));
    let deleted: i64 = writer
        .db
        .query_row("SELECT count(*) FROM audit", [], |r| r.get(0))?;
    assert_eq!(deleted, 2);
    let page = reader.catalog_page("library", &json!({"offset":100}))?;
    assert_eq!(page.items[0].title, "102");
    reader.db.execute("DELETE FROM tracks WHERE id='2'", [])?;
    assert_eq!(index::state(&reader.db)?.0, first + 3);
    let page = reader.catalog_page("library", &json!({"offset":200}))?;
    assert_eq!(page.items[0].title, "203");
    Ok(())
}

#[test]
fn a_pending_external_write_cannot_publish_a_stale_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut reader = Library::open(dir.path())?;
    let writer = Library::open(dir.path())?;
    reader.db.busy_timeout(std::time::Duration::ZERO)?;
    populate(&writer.db)?;
    writer
        .db
        .execute_batch("BEGIN IMMEDIATE; DELETE FROM tracks WHERE id='0';")?;
    let before = reader.catalog_page("library", &json!({}))?;
    assert_eq!(before.items[0].title, "0");
    assert!(reader.catalog.cursor.is_none());
    writer.db.execute_batch("COMMIT")?;
    let after = reader.catalog_page("library", &json!({"offset":100}))?;
    assert_eq!(after.items[0].title, "101");
    Ok(())
}

#[test]
fn jumps_and_continuations_use_current_track_order_across_connections() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let writer = Library::open(dir.path())?;
    populate(&writer.db)?;
    let mut lib = Library::open(dir.path())?;
    let (revision, valid) = index::state(&lib.db)?;
    assert!(!valid);
    let page = lib.catalog_page("library", &json!({"offset":300}))?;
    assert_eq!(page.items[0].title, "300");
    assert!(page.more);
    assert_eq!(lib.catalog.cursor.as_ref().unwrap().path, "0400");
    writer.set("playback-resume", json!({"position":42}))?;
    assert_eq!(index::state(&lib.db)?, (revision, true));
    assert_eq!(
        lib.catalog_page("library", &json!({"offset":400}))?.items[0].title,
        "400"
    );

    writer.db.execute("DELETE FROM tracks WHERE id='0'", [])?;
    let page = lib.catalog_page("library", &json!({"offset":500}))?;
    assert_eq!(page.items[0].title, "501");
    writer
        .db
        .execute("UPDATE tracks SET path='zzz' WHERE id='1'", [])?;
    let page = lib.catalog_page("library", &json!({"offset":600}))?;
    assert_eq!(page.items[0].title, "602");
    assert_eq!(page.items.last().unwrap().title, "1");
    assert!(!page.more);
    let past_end = lib.catalog_page("home", &json!({"offset":u64::MAX}))?;
    assert!(past_end.items.is_empty());
    assert!(!past_end.more);
    Ok(())
}

#[test]
fn offset_skips_invalid_snapshots_but_does_not_hide_sql_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    populate(&lib.db)?;
    // Changes by an older writer must invalidate the cursor as well.
    let legacy = Connection::open(dir.path().join("library.sqlite"))?;
    legacy.execute("UPDATE tracks SET data='{\"title\":1}' WHERE id='1'", [])?;
    lib.db
        .execute("UPDATE tracks SET data='{' WHERE id='2'", [])?;
    let page = lib.catalog_page("home", &json!({"offset":250}))?;
    assert_eq!(page.items[0].title, "252");
    assert_eq!(
        lib.catalog_page("home", &json!({"offset":350}))?.items[0].title,
        "352"
    );
    legacy.execute("UPDATE tracks SET data=X'FF' WHERE id='3'", [])?;
    assert!(lib.catalog_page("home", &json!({"offset":450})).is_err());
    legacy.execute("DELETE FROM tracks WHERE id IN ('1','2','3')", [])?;
    assert!(!index::state(&lib.db)?.1);
    let page = lib.catalog_page("home", &json!({"offset":200}))?;
    assert_eq!(page.items[0].title, "203");
    assert!(index::state(&lib.db)?.1);
    // A BLOB containing valid UTF-8 JSON is still not a TEXT snapshot.
    lib.db
        .execute("UPDATE tracks SET data=X'7B7D' WHERE id='4'", [])?;
    assert!(lib.catalog_page("home", &json!({"offset":300})).is_err());
    Ok(())
}

#[test]
fn scan_and_download_keep_verified_state_without_blessing_external_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    let music = dir.path().join("music");
    std::fs::create_dir(&music)?;
    std::fs::write(music.join("song.mp3"), b"scan")?;
    lib.add_folder(&music)?;
    lib.scan(&std::sync::atomic::AtomicBool::new(false))?;
    let (revision, verified) = index::state(&lib.db)?;
    assert!(revision > 0 && verified);

    let downloads = dir.path().join("downloads");
    std::fs::create_dir(&downloads)?;
    let path = downloads.join("song.mp3");
    std::fs::write(&path, b"download")?;
    let mut writer = Library::open(dir.path())?;
    writer.index_download(&path, Item::default())?;
    let (next, verified) = index::state(&lib.db)?;
    assert!(next > revision && verified);
    lib.db
        .execute("INSERT INTO tracks VALUES('bad','!','root','','bad')", [])?;
    writer.index_download(&path, Item::default())?;
    assert!(!index::state(&lib.db)?.1);
    Ok(())
}

#[test]
fn an_uncommitted_view_does_not_replace_the_saved_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    populate(&lib.db)?;
    lib.catalog_page("library", &json!({}))?;
    lib.db
        .execute_batch("BEGIN; DELETE FROM tracks WHERE id='0'")?;
    let temporary = lib.catalog_page("library", &json!({"offset":100}))?;
    assert_eq!(temporary.items[0].title, "101");
    lib.db.execute_batch("ROLLBACK")?;
    let stable = lib.catalog_page("library", &json!({"offset":200}))?;
    assert_eq!(stable.items[0].title, "200");
    Ok(())
}

#[test]
fn legacy_catalog_is_verified_lazily_and_only_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let legacy = Connection::open(dir.path().join("library.sqlite"))?;
    legacy.execute_batch(
        "CREATE TABLE tracks(id TEXT PRIMARY KEY,path TEXT UNIQUE NOT NULL,
         root TEXT NOT NULL,stamp TEXT NOT NULL,data TEXT NOT NULL);",
    )?;
    populate(&legacy)?;
    drop(legacy);
    let mut lib = Library::open(dir.path())?;
    lib.catalog_page("library", &json!({}))?;
    assert!(!index::state(&lib.db)?.1);
    let page = lib.catalog_page("library", &json!({"offset":500}))?;
    assert_eq!(page.items[0].title, "500");
    drop(lib);
    assert!(index::state(&Library::open(dir.path())?.db)?.1);
    Ok(())
}

#[test]
fn continuations_preserve_group_deduplication_and_reset_on_filter_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    populate(&lib.db)?;
    // The first group appears again after the lookahead of the first page.
    lib.db.execute(
        "INSERT INTO tracks SELECT 'copy','0200b',root,stamp,data FROM tracks WHERE id='0'",
        [],
    )?;
    for kind in ["artist", "album"] {
        let mut args = json!({"kind":kind,"query":"äbc"});
        lib.catalog_page("search", &args)?;
        args["offset"] = json!(100);
        let page = lib.catalog_page("search", &args)?;
        let prefix = if kind == "artist" { "A" } else { "B" };
        assert_eq!(page.items[0].title, format!("{prefix}100"));
        assert_eq!(page.items[99].title, format!("{prefix}199"));
    }
    let changed = lib.catalog_page("search", &json!({"query":"other","offset":200}))?;
    assert_eq!(changed.items[0].title, "401");
    let last = lib.catalog_page("search", &json!({"query":"other","offset":300}))?;
    assert_eq!(last.items[0].title, "601");
    assert_eq!(last.items.len(), 5);
    assert!(!last.more);
    Ok(())
}

#[test]
fn verified_filtered_jumps_return_the_same_complete_page_as_full_decoding() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    populate(&lib.db)?;
    lib.db.execute(
        "UPDATE tracks SET data=json_set(data,'$.cover','art.png','$.duration_ms',12345)",
        [],
    )?;
    // A plain jump validates the external rows. A transaction forces full decoding.
    lib.catalog_page("library", &json!({"offset":300}))?;
    assert!(index::state(&lib.db)?.1);
    for kind in ["track", "artist", "album"] {
        let args = json!({"query":"ÄBc", "offset":140, "kind":kind});
        lib.db.execute_batch("BEGIN")?;
        let reference = lib.catalog_page("search", &args)?;
        lib.db.execute_batch("ROLLBACK")?;
        let actual = lib.catalog_page("search", &args)?;
        assert_eq!(actual.items[0].cover, "art.png");
        assert_eq!(actual.items, reference.items);
        assert_eq!(actual.more, reference.more);
    }
    Ok(())
}

#[test]
fn reads_only_one_more_valid_row_than_the_requested_page() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    lib.db.execute_batch(
        "INSERT INTO tracks VALUES('bad','!','root','','malformed JSON');
         WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<100)
         INSERT INTO tracks SELECT i,printf('%03d',i),'root','',json_object('title',cast(i AS TEXT)) FROM n;
         INSERT INTO tracks VALUES('tail','zzz','root','',X'FF');",
    )?;
    // The BLOB past the lookahead is a SQL type error if the entire table is read.
    let page = lib.catalog_page("library", &json!({}))?;
    assert_eq!(page.items.len(), 100);
    assert_eq!(page.items[0].title, "0");
    assert_eq!(page.items[99].title, "99");
    assert!(page.more);
    assert!(lib.tracks().is_err());
    lib.db.execute("DELETE FROM tracks WHERE id='tail'", [])?;
    let page = lib.catalog_page("library", &json!({"offset":1}))?;
    assert_eq!(page.offset, 1);
    assert_eq!(page.items.len(), 100);
    assert_eq!(page.items[99].title, "100");
    assert!(!page.more);
    Ok(())
}

#[test]
fn search_filters_before_grouping_and_paging() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    for (path, artist, alias) in [
        ("a", "A", ""),
        ("b", "A", "ÄBC"),
        ("c", "A", "äbc"),
        ("d", "B", "äBC"),
    ] {
        let data = json!({
            "artist": artist, "album": "Box", "cover": path, "search_aliases": [alias]
        });
        lib.db.execute(
            "INSERT INTO tracks VALUES(?1,?1,'root','',?2)",
            params![path, data.to_string()],
        )?;
    }
    for kind in ["album", "artist"] {
        let mut args = json!({"kind":kind, "query":"äBc"});
        let page = lib.catalog_page("search", &args)?;
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].cover, "b");
        args["offset"] = json!(1);
        let page = lib.catalog_page("search", &args)?;
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].cover, "d");
        assert!(!page.more);
    }
    let album = lib.catalog_page("album", &json!({"id":"A\u{1f}Box","query":"none"}))?;
    assert_eq!(album.title, "Box");
    assert!(album.items.is_empty());
    Ok(())
}

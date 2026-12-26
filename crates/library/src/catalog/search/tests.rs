use super::*;

#[test]
fn blob_matches_unicode_and_literal_substrings_without_joining_aliases() -> Result<()> {
    let db = Connection::open_in_memory()?;
    let mut item = Item {
        title: "ÄBC".into(),
        artist: "歌 手".into(),
        album: "A%_\u{392}".into(),
        // Include Greek omicron and sigma to exercise contextual lowercasing.
        search_aliases: vec!["foo\0bar".into(), "MiXeD".into(), "\u{39f}\u{3a3}".into()],
        ..Default::default()
    };
    for kind in ["track", "playlist"] {
        item.kind = kind.into();
        let blob = terms(&item);
        for (query, expected) in [
            ("äbc", true),
            ("BC 歌", true),
            ("手 A%_", true),
            ("o\0ba", true),
            ("MIXED", true),
            ("\u{3bf}\u{3c2}", true),
            ("\u{3b2}foo", false),
            ("barMixed", false),
            ("A%\u{392}", false),
        ] {
            let needle = query.to_lowercase();
            let matched: bool = db.query_row(
                "SELECT instr(?1,?2)>0",
                params![&blob, needle.as_bytes()],
                |row| row.get(0),
            )?;
            assert_eq!(matched, matches_query(&item, &needle));
            assert_eq!(matched, expected && (kind == "track" || query == "äbc"));
        }
    }
    Ok(())
}

#[test]
fn legacy_backfill_preserves_search_pages_and_continuations_after_reopening() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let legacy = Connection::open(dir.path().join("library.sqlite"))?;
    legacy.execute_batch(
        "CREATE TABLE tracks(id TEXT PRIMARY KEY,path TEXT UNIQUE NOT NULL,
             root TEXT NOT NULL,stamp TEXT NOT NULL,data TEXT NOT NULL);
         WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<649)
         INSERT INTO tracks SELECT i,printf('%04d',i),'root','',
             json_object('title',cast(i AS TEXT),'cover','art.png','duration_ms',123,
                         'search_aliases',json_array(CASE WHEN i%2=0 THEN 'ÄBC' ELSE 'other' END))
             FROM n;",
    )?;
    drop(legacy);
    let mut lib = Library::open(dir.path())?;
    let (revision, verified) = index::state(&lib.db)?;
    assert!(!verified && !current(&lib.db, revision)?);
    let before = lib.catalog_page("search", &json!({"query":"äbc","offset":125}))?;
    assert_eq!(before.items[0].title, "250");
    lib.prepare_search()?;
    drop(lib);

    let mut lib = Library::open(dir.path())?;
    assert_eq!(index::state(&lib.db)?, (revision, true));
    assert!(current(&lib.db, revision)?);
    for offset in [125, 225, 0, 170, 275, 325, u64::MAX] {
        let args = json!({"query":"ÄBc","offset":offset});
        // A caller-owned transaction always uses the original full decoder.
        lib.db.execute_batch("BEGIN")?;
        let reference = lib.catalog_page("search", &args)?;
        lib.db.execute_batch("ROLLBACK")?;
        let actual = lib.catalog_page("search", &args)?;
        assert_eq!(actual.items, reference.items);
        assert_eq!(actual.more, reference.more);
        assert_eq!(actual.offset, offset);
        if actual.more {
            assert_eq!(
                lib.catalog.cursor.as_ref().unwrap().path,
                format!("{:04}", (offset + PAGE_SIZE as u64) * 2)
            );
        }
    }
    Ok(())
}

#[test]
fn external_change_invalidates_terms_even_after_track_validation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    let writer = Connection::open(dir.path().join("library.sqlite"))?;
    writer.execute_batch(
        "INSERT INTO tracks VALUES('a','a','root','',json_object('title','old'));",
    )?;
    lib.prepare_search()?;
    lib.db.busy_timeout(std::time::Duration::ZERO)?;
    writer.execute_batch("BEGIN IMMEDIATE")?;
    lib.prepare_search()?; // A current index must not take a writer lock.
    writer.execute_batch("UPDATE tracks SET data=json_object('title','new'); COMMIT;")?;
    let args = json!({"query":"new"});
    assert_eq!(lib.catalog_page("search", &args)?.items.len(), 1);
    lib.catalog_page("library", &json!({"offset":100}))?;
    let (revision, verified) = index::state(&lib.db)?;
    assert!(verified && !current(&lib.db, revision)?);
    assert_eq!(lib.catalog_page("search", &args)?.items.len(), 1);
    lib.prepare_search()?;
    assert!(current(&lib.db, revision)?);
    assert_eq!(lib.catalog_page("search", &args)?.items.len(), 1);
    assert!(
        lib.catalog_page("search", &json!({"query":"old"}))?
            .items
            .is_empty()
    );
    Ok(())
}

#[test]
fn failed_backfill_is_atomic_and_retries_only_after_a_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    lib.db.execute_batch(
        "INSERT INTO tracks VALUES('a','a','root','',json_object('title','old')),
                                  ('b','b','root','','{}');",
    )?;
    lib.prepare_search()?;
    let saved_terms = |db: &Connection| {
        db.query_row("SELECT terms FROM catalog_search WHERE path='a'", [], |r| {
            r.get::<_, Vec<u8>>(0)
        })
    };
    let old = saved_terms(&lib.db)?;
    lib.db.execute_batch(
        "UPDATE tracks SET data=json_object('title','new') WHERE id='a';
         UPDATE tracks SET data='{' WHERE id='b';",
    )?;
    let args = json!({"query":"new"});
    for blob in [false, true] {
        if blob {
            lib.db
                .execute("UPDATE tracks SET data=X'7B7D' WHERE id='b'", [])?;
        }
        lib.prepare_search()?;
        let (revision, verified) = index::state(&lib.db)?;
        assert!(!verified && !current(&lib.db, revision)?);
        assert_eq!(saved_terms(&lib.db)?, old);
        let changes = lib.db.total_changes();
        lib.prepare_search()?;
        assert_eq!(lib.db.total_changes(), changes);
        let result = lib.catalog_page("search", &args);
        if blob {
            assert!(result.is_err());
        } else {
            assert_eq!(result?.items.len(), 1);
        }
    }
    lib.db
        .execute("UPDATE tracks SET data='{}' WHERE id='b'", [])?;
    lib.prepare_search()?;
    assert_ne!(saved_terms(&lib.db)?, old);
    let (revision, verified) = index::state(&lib.db)?;
    assert!(verified && current(&lib.db, revision)?);
    Ok(())
}

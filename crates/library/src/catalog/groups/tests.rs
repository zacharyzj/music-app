use super::*;
use std::sync::atomic::AtomicBool;

fn reference(lib: &mut Library, args: &Value) -> Result<Page> {
    // A caller-owned transaction takes the original streaming path.
    lib.db.execute_batch("BEGIN")?;
    let page = lib.catalog_page("search", args)?;
    lib.db.execute_batch("ROLLBACK")?;
    Ok(page)
}

#[test]
fn projected_pages_follow_the_first_matching_path_across_interleaved_groups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let lib = Library::open(dir.path())?;
    lib.db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<1279)
         INSERT INTO tracks SELECT i,printf('%04d',i),'root','',
             json_object('artist',printf('Singer %d',(i*37)%320),
                         'album',printf('Disc %d',(i/320)%2),
                         'cover',printf('art-%04d',i),
                         'subtitle',printf('song-%04d',i),
                         'search_aliases',json_array(CASE WHEN i>=640 THEN 'Älias' ELSE '' END))
             FROM n;",
    )?;
    lib.prepare_search()?;
    drop(lib);
    let mut lib = Library::open(dir.path())?;
    for kind in ["artist", "album"] {
        for query in ["", "älIAS"] {
            for offset in [113, 213, 0, 100, 510, 610, u64::MAX] {
                let args = json!({"kind":kind,"query":query,"offset":offset});
                let expected = reference(&mut lib, &args)?;
                let page = lib.catalog_page("search", &args)?;
                assert_eq!(page.items, expected.items);
                assert_eq!(page.offset, offset);
                assert_eq!(page.more, expected.more);
                if page.more {
                    let cursor = lib.catalog.cursor.as_ref().unwrap();
                    assert_eq!(cursor.representatives, query.is_empty());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn downloads_move_representatives_and_scans_replace_deleted_leaders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let downloads = dir.path().join("downloads");
    std::fs::create_dir(&downloads)?;
    let mut writer = Library::open(dir.path())?;
    let mut reader = Library::open(dir.path())?;
    let add = |writer: &mut Library, name: &str, artist: &str| -> Result<()> {
        let path = downloads.join(name);
        std::fs::write(&path, b"fixture")?;
        writer.index_download(
            &path,
            Item {
                key: ResourceKey {
                    source: "test".into(),
                    id: name.into(),
                },
                artist: artist.into(),
                album: "Disc".into(),
                subtitle: name.into(),
                ..Default::default()
            },
        )
    };
    let representatives = |reader: &mut Library| -> Result<Vec<String>> {
        let page = reader.catalog_page("library", &json!({"kind":"album"}))?;
        Ok(page.items.into_iter().map(|item| item.subtitle).collect())
    };
    add(&mut writer, "z.mp3", "A")?;
    add(&mut writer, "m.mp3", "B")?;
    add(&mut writer, "a.mp3", "A")?;
    assert_eq!(representatives(&mut reader)?, ["a.mp3", "m.mp3"]);
    add(&mut writer, "a.mp3", "B")?;
    assert_eq!(representatives(&mut reader)?, ["a.mp3", "z.mp3"]);
    std::fs::remove_file(downloads.join("a.mp3"))?;
    writer.scan(&AtomicBool::new(false))?;
    assert_eq!(representatives(&mut reader)?, ["m.mp3", "z.mp3"]);
    Ok(())
}

#[test]
fn a_legacy_writer_cannot_publish_stale_representatives() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path())?;
    lib.db.execute_batch(
        "INSERT INTO tracks VALUES('a','a','','',json_object('artist','Old')),
                                  ('b','b','','',json_object('artist','Removed'));",
    )?;
    lib.prepare_search()?;
    assert!(search::current(&lib.db, index::state(&lib.db)?.0)?);
    // A previous release writes terms only and publishes its own revision.
    let old = Connection::open(dir.path().join("library.sqlite"))?;
    old.execute_batch(
        "BEGIN IMMEDIATE;
         UPDATE tracks SET data=json_object('artist','New A') WHERE path='a';
         DELETE FROM tracks WHERE path='b';
         INSERT INTO tracks VALUES('c','c','','',json_object('artist','New C'));
         DELETE FROM catalog_search WHERE path='b';
         INSERT INTO catalog_search(path,terms) VALUES('a',CAST('new a' AS BLOB)),
                                                       ('c',CAST('new c' AS BLOB))
             ON CONFLICT(path) DO UPDATE SET terms=excluded.terms;
         UPDATE catalog_state SET unchecked=0;
         UPDATE catalog_search_state SET revision=(SELECT revision FROM catalog_state);
         COMMIT;",
    )?;
    let (revision, verified) = index::state(&lib.db)?;
    assert!(verified && !search::current(&lib.db, revision)?);
    for rebuilt in [false, true] {
        if rebuilt {
            lib.prepare_search()?;
            assert!(search::current(&lib.db, revision)?);
        }
        for query in ["", "new"] {
            let args = json!({"kind":"artist","query":query});
            let page = lib.catalog_page("search", &args)?;
            assert_eq!(page.items.len(), 2);
            assert_eq!(page.items[0].title, "New A");
            assert_eq!(page.items[1].title, "New C");
        }
    }
    Ok(())
}

#[test]
fn old_terms_are_not_used_as_empty_group_keys_before_backfill() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let old = Connection::open(dir.path().join("library.sqlite"))?;
    old.execute_batch(
        "CREATE TABLE tracks(id TEXT PRIMARY KEY,path TEXT UNIQUE NOT NULL,root TEXT NOT NULL,
             stamp TEXT NOT NULL,data TEXT NOT NULL);
         INSERT INTO tracks VALUES('1','1','','',json_object('artist','A')),
                                  ('2','2','','',json_object('artist','a'));
         CREATE TABLE catalog_state AS SELECT 7 AS revision, 0 AS unchecked;
         CREATE TABLE catalog_search(path TEXT PRIMARY KEY,terms BLOB NOT NULL) WITHOUT ROWID;
         CREATE TABLE catalog_search_state AS SELECT 7 AS revision;",
    )?;
    let mut lib = Library::open(dir.path())?;
    let args = json!({"kind":"artist","query":"a"});
    assert!(!search::current(&lib.db, 7)?);
    let expected = lib.catalog_page("search", &args)?;
    assert_eq!(expected.items.len(), 2);
    lib.prepare_search()?;
    assert!(search::current(&lib.db, 7)?);
    assert_eq!(lib.catalog_page("search", &args)?.items, expected.items);
    // An external malformed snapshot must retire both the search and group indexes.
    old.execute("UPDATE tracks SET data='{' WHERE id='1'", [])?;
    lib.prepare_search()?;
    let page = lib.catalog_page("library", &json!({"kind":"artist"}))?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].title, "a");
    Ok(())
}

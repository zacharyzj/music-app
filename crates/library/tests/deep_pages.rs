//! Synthetic SQLite benchmark. Run in isolation with --release --ignored --nocapture.
use anyhow::Result;
use music_core::{MusicSource, Request};
use music_library::{Library, PAGE_SIZE};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const TRACKS: i64 = 200_000;

fn measure(
    lib: &mut Library,
    op: &str,
    mut args: Value,
    offset: usize,
    title: &dyn Fn(usize) -> String,
) -> Duration {
    args["offset"] = json!(offset);
    let request = Request::new(op, args);
    let start = Instant::now();
    let page = lib.call(request).expect("catalog page");
    let elapsed = start.elapsed();
    assert_eq!(page["offset"], offset);
    assert_eq!(page["items"].as_array().unwrap().len(), PAGE_SIZE);
    for (i, row) in page["items"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["title"], title(offset + i));
    }
    assert_eq!(page["more"], true);
    elapsed
}

#[test]
#[ignore = "creates a temporary 200k-track catalog"]
fn deep_pages() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Library::open(dir.path())?;
    let start = Instant::now();
    db.db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i+1 < ?1)
         INSERT INTO tracks SELECT i,printf('/music/%08d.flac',i),'/music','v1',
            json_object('key',json_object('id',cast(i AS TEXT),'source','local'),
                        'kind','track','title',printf('Song %06d',i),
                        'artist',printf('Artist %04d',i/100),
                        'album',printf('Album %05d',i/10),
                        'subtitle',printf('Artist %04d / Album %05d',i/100,i/10),
                        'duration_ms',190000,'search_aliases',
                        json_array(CASE WHEN i%2=0 THEN 'Alternate' ELSE 'Other' END))
         FROM n",
        [TRACKS],
    )?;
    println!(
        "insert {TRACKS} tracks {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    // External SQL writes are not trusted. Measure their first jump separately
    // so that the one-time validation cost is never hidden in a median.
    let jump = measure(&mut db, "library", json!({}), 190_000, &|i| {
        format!("Song {i:06}")
    });
    println!("first plain jump after SQL import {jump:?}");
    // Simulate upgrading an existing library. No folders are registered in
    // this fixture. Count any one-time index preparation separately.
    let prepare = Instant::now();
    db.scan(&std::sync::atomic::AtomicBool::new(false))?;
    println!(
        "prepare existing catalog {:.3} ms",
        prepare.elapsed().as_secs_f64() * 1000.
    );
    let title = |i: usize| format!("Song {i:06}");
    let alias = |i: usize| title(2 * i);
    let rare = |i: usize| title(198_000 + i);
    for (label, query, offset, expected) in [
        (
            "alias",
            "aLteRnAte",
            95_000,
            &alias as &dyn Fn(usize) -> String,
        ),
        ("title", "song", 190_000, &title as &dyn Fn(usize) -> String),
        ("rare", "Song 198", 800, &rare),
    ] {
        let mut samples = Vec::new();
        for _ in 0..5 {
            // This is the first query on this connection. No page, cursor or
            // previous result for the term has been loaded.
            let mut fresh = Library::open(dir.path())?;
            samples.push(measure(
                &mut fresh,
                "search",
                json!({"query":query}),
                offset,
                expected,
            ));
        }
        samples.sort_unstable();
        println!(
            "cold {label} median {:.3} ms; {samples:?}",
            samples[2].as_secs_f64() * 1000.
        );
    }
    let pages: i64 = db.db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let size: i64 = db.db.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    println!("catalog bytes {}", pages * size);
    for (label, op, args, offset, stride) in [
        ("plain", "library", json!({}), 190_000, 1),
        ("alias", "search", json!({"query":"aLteRnAte"}), 95_000, 2),
        ("album", "library", json!({"kind":"album"}), 19_000, 10),
    ] {
        let title = |i| {
            if label == "album" {
                format!("Album {i:05}")
            } else {
                format!("Song {:06}", i * stride)
            }
        };
        let mut samples = [vec![], vec![], vec![]];
        for _ in 0..5 {
            let mut lib = Library::open(dir.path())?;
            for (slot, i) in [0, offset, offset + PAGE_SIZE].into_iter().enumerate() {
                samples[slot].push(measure(&mut lib, op, args.clone(), i, &title));
            }
        }
        for (phase, mut times) in ["first", "jump", "next"].into_iter().zip(samples) {
            times.sort();
            println!(
                "{label} {phase} median {:.3} ms; {times:?}",
                times[times.len() / 2].as_secs_f64() * 1000.
            );
        }
    }
    Ok(())
}

fn measure_group(
    lib: &mut Library,
    kind: &str,
    filtered: bool,
    offset: usize,
    total: usize,
) -> Duration {
    let mut args = json!({"kind":kind, "offset":offset});
    if filtered {
        args["query"] = json!("sPeCiAl");
    }
    let request = Request::new(if filtered { "search" } else { "library" }, args);
    let start = Instant::now();
    let page = lib.call(request).expect("group page");
    let elapsed = start.elapsed();
    let rows = page["items"].as_array().unwrap();
    assert_eq!(page["offset"], offset);
    assert_eq!(page["more"], offset + PAGE_SIZE < total);
    assert_eq!(rows.len(), (total - offset).min(PAGE_SIZE));
    for (i, row) in rows.iter().enumerate() {
        // The first two rounds in each block present both albums of 100
        // artists. The alias matches only even ranks, starting in round six.
        let pos = (offset + i) * if filtered { 2 } else { 1 };
        let block = pos / if kind == "album" { 200 } else { 100 };
        let rank = block * 100 + pos % 100;
        let disc = if kind == "album" { pos / 100 % 2 } else { 0 };
        let first = block * 2000 + disc * 100 + pos % 100 + if filtered { 600 } else { 0 };
        let artist = format!("Artist {:04}", (rank * 7919 + 123) % 10_000);
        let album = format!("Album {:03}", rank % 137 + disc * 137);
        let (key, title) = if kind == "album" {
            (format!("{artist}\u{1f}{album}"), album)
        } else {
            (artist.clone(), artist)
        };
        assert_eq!(row["kind"], kind);
        assert_eq!(row["key"], json!({"source":"local","id":key}));
        assert_eq!(row["title"], title);
        assert_eq!(row["subtitle"], format!("Track {first:06}"));
        assert_eq!(row["cover"], format!("art/{first:06}.jpg"));
    }
    elapsed
}

#[test]
#[ignore = "creates a temporary 200k-track catalog with interleaved albums and artists"]
fn aggregate_pages() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Library::open(dir.path())?;
    // Interleave 100 distinct artists in each 2,000-path block. A permutation
    // of their ranks breaks alphabetical ordering. Album names deliberately
    // recur across artists, and each album's ten tracks are 200 paths apart.
    let insert = Instant::now();
    db.db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i+1 < ?1),
             songs(i,r,disc) AS (SELECT i,i/2000*100+i%100,i/100%2 FROM n)
         INSERT INTO tracks SELECT i,printf('/music/%08d.flac',i),'/music','v1',
            json_object('key',json_object('id',cast(i AS TEXT),'source','local'),
                        'kind','track','title',printf('Song %06d',i),
                        'artist',printf('Artist %04d',(r*7919+123)%10000),
                        'album',printf('Album %03d',r%137+disc*137),
                        'subtitle',printf('Track %06d',i),
                        'cover',printf('art/%06d.jpg',i),
                        'duration_ms',190000,'search_aliases',
                        json_array(CASE WHEN r%2=0 AND i/100%20>=6 THEN 'Special' ELSE 'Other' END))
         FROM songs",
        [TRACKS],
    )?;
    let insert_ms = insert.elapsed().as_secs_f64() * 1000.;
    let prepare = Instant::now();
    let warnings = db.scan(&std::sync::atomic::AtomicBool::new(false))?;
    let prepare_ms = prepare.elapsed().as_secs_f64() * 1000.;
    assert!(warnings.is_empty());
    let pages: i64 = db.db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let size: i64 = db.db.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    println!(
        "aggregate tracks={TRACKS} insert_ms={insert_ms:.3} prepare_ms={prepare_ms:.3} catalog_bytes={}",
        pages * size
    );
    drop(db);

    for filtered in [false, true] {
        for (kind, groups) in [("album", 20_000), ("artist", 10_000)] {
            let total = if filtered { groups / 2 } else { groups };
            let jump = total * 95 / 100;
            let mut samples = [vec![], vec![], vec![]];
            for run in 0..5 {
                // No previous page or cursor on the deep-jump connection.
                let mut deep = Library::open(dir.path())?;
                samples[0].push(measure_group(&mut deep, kind, filtered, jump, total));
                samples[1].push(measure_group(
                    &mut deep,
                    kind,
                    filtered,
                    jump + PAGE_SIZE,
                    total,
                ));
                let mut home = Library::open(dir.path())?;
                samples[2].push(measure_group(&mut home, kind, filtered, 0, total));
                if run == 4 {
                    measure_group(&mut deep, kind, filtered, total - PAGE_SIZE / 2, total);
                }
            }
            for ((phase, offset), mut times) in
                [("jump", jump), ("next", jump + PAGE_SIZE), ("first", 0)]
                    .into_iter()
                    .zip(samples)
            {
                times.sort_unstable();
                println!(
                    "aggregate kind={kind} filtered={filtered} phase={phase} offset={offset} runs=5 median_ms={:.3}",
                    times[2].as_secs_f64() * 1000.
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "measures selective, broad and absent substring queries on 200k tracks"]
fn inverted_search() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Library::open(dir.path())?;
    db.db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i+1 < ?1)
         INSERT INTO tracks SELECT i,printf('/music/%08d.flac',i),'/music','v1',
            json_object('key',json_object('id',cast(i AS TEXT),'source','local'),
                        'title',printf('Song %06d',i),'kind','track',
                        'artist',printf('Artist %04d',i/100),'album',printf('Album %05d',i/10),
                        'search_aliases',json_array(CASE WHEN i%997=0 THEN '长夜星河 Stardust' ELSE 'Other' END))
         FROM n", [TRACKS])?;
    let start = Instant::now();
    db.scan(&std::sync::atomic::AtomicBool::new(false))?;
    let prep = start.elapsed().as_secs_f64() * 1000.;
    let bytes: i64 = db.db.query_row(
        "SELECT page_count*page_size FROM pragma_page_count,pragma_page_size",
        [],
        |r| r.get(0),
    )?;
    println!("search_bench prep_ms={prep:.3} bytes={bytes}");
    drop(db);
    for (kind, term, skip, first, step, total) in [
        ("title", "Song 198", 800, 198_000, 1, 1000),
        ("alias", "StaRdUst", 100, 0, 997, 201),
        ("chinese", "星河", 100, 0, 997, 201),
        ("missing", "长夜曙光", 0, 0, 1, 0),
        ("short", "On", 190_000, 0, 1, 200_000),
        ("broad", "song", 190_000, 0, 1, 200_000),
    ] {
        let mut samples = Vec::new();
        for _ in 0..5 {
            let mut db = Library::open(dir.path())?;
            let request = Request::new("search", json!({"query":term,"offset":skip}));
            let start = Instant::now();
            let page = db.call(request).expect("search result");
            samples.push(start.elapsed());
            assert_eq!(page["offset"], skip);
            let rows = page["items"].as_array().unwrap();
            assert_eq!(rows.len(), (total - skip).min(PAGE_SIZE));
            assert_eq!(page["more"], total > skip + PAGE_SIZE);
            for (n, item) in rows.iter().enumerate() {
                assert_eq!(
                    item["title"],
                    format!("Song {:06}", first + (skip + n) * step)
                );
            }
        }
        samples.sort_unstable();
        println!(
            "search_bench kind={kind} ms={:.3}",
            samples[2].as_secs_f64() * 1000.
        );
    }
    Ok(())
}

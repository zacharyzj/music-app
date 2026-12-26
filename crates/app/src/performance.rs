//! Run each ignored test in a fresh test process, with one test thread.
use super::*;

fn track(i: usize) -> Item {
    Item {
        key: ResourceKey {
            source: "local".into(),
            id: format!("00000000-0000-0000-0000-{i:012}"),
        },
        kind: "track".into(),
        title: format!("Song {i:06}"),
        artist: format!("Artist {:04}", i / 100),
        album: format!("Album {:05}", i / 10),
        subtitle: format!("Artist {:04} / Album {:05}", i / 100, i / 10),
        duration_ms: 190_000,
        ..Default::default()
    }
}

#[cfg(windows)]
fn memory(stage: &str) {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&counters) as u32;
    // SAFETY: the extended structure contains the base counters as its prefix.
    // Its size selects the extended layout, and the current process handle is borrowed.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), size) };
    assert_ne!(ok, 0);
    let mib = |bytes: usize| bytes as f64 / 1048576.;
    println!(
        "{stage}: private {:.2} MiB, peak commit {:.2} MiB, working set {:.2} MiB",
        mib(counters.PrivateUsage),
        mib(counters.PeakPagefileUsage),
        mib(counters.WorkingSetSize)
    );
}

#[test]
#[cfg(windows)]
#[ignore = "measures process-wide memory; run alone"]
fn queue_memory() -> Result<()> {
    let count = std::env::var("MUSIC_BENCH_TRACKS").map_or(Ok(100_000), |s| s.parse::<usize>())?;
    assert!(count > 1);
    let _clock = test_ui::test_clock()?;
    let dir = tempfile::tempdir()?;
    let db = Library::open(dir.path())?;
    let ui = AppWindow::new()?;
    let mut s = UiState::new(Queue::default(), Default::default(), vec![]);
    let mut checkpoint = resume::Checkpoint::default();
    refresh_queue(&ui, &s);
    checkpoint.save_changes(&db, &ui, &s)?;
    println!("tracks {count}");
    memory("empty");
    s.queue
        .replace((0..count).map(track).collect::<Vec<_>>(), Some(0), 0);
    memory("items");
    refresh_queue(&ui, &s);
    assert_eq!(ui.get_queue().row_count(), count);
    assert_eq!(
        ui.get_queue().row_data(count - 1).unwrap().title.as_str(),
        track(count - 1).title
    );
    memory("model");
    checkpoint.save_changes(&db, &ui, &s)?;
    memory("checkpoint");
    let start = Instant::now();
    for _ in 0..9 {
        checkpoint.save_changes(&db, &ui, &s)?;
    }
    println!("unchanged checkpoint mean {:?}", start.elapsed() / 9);
    s.queue.push(track(count));
    refresh_queue(&ui, &s);
    checkpoint.save_changes(&db, &ui, &s)?;
    memory("append and save");
    assert_eq!(ui.get_queue().row_count(), count + 1);
    Ok(())
}

#[test]
#[ignore = "measures updating a large page model; run alone"]
fn append_pages() -> Result<()> {
    const LOADED: usize = 50_000;
    let _clock = test_ui::test_clock()?;
    let ui = AppWindow::new()?;
    let mut s = UiState::new(Queue::default(), Default::default(), vec![]);
    s.items = (0..LOADED).map(track).collect();
    s.update_rows(&ui);
    let (jobs, _rx) = mpsc::channel();
    let (player, _commands) = mpsc::channel();
    let (covers, _requests) = mpsc::sync_channel(128);
    let generation = AtomicU64::new(1);
    let mut samples = vec![];
    for _ in 0..7 {
        let start = s.items.len();
        let end = start + music_library::PAGE_SIZE;
        let page = Page {
            items: (start..end).map(track).collect(),
            offset: start as u64,
            more: true,
            ..Default::default()
        };
        let reply = Reply {
            source: "local".into(),
            op: "library".into(),
            args: json!({"offset":start}),
            value: Ok(json!(page)),
            generation: 1,
        };
        let now = Instant::now();
        s.finish_page(&ui, &jobs, &generation, &player, &covers, reply);
        samples.push(now.elapsed());
        assert_eq!(ui.get_rows().row_count(), end);
        assert_eq!(
            ui.get_rows().row_data(end - 1).unwrap().title.as_str(),
            track(end - 1).title
        );
    }
    samples.sort();
    println!(
        "append after {LOADED} median {:?}; {samples:?}",
        samples[samples.len() / 2]
    );
    Ok(())
}

#[test]
#[ignore = "measures SQLite queue saves and WAL growth; run alone"]
fn queue_changes() -> Result<()> {
    const RUNS: usize = 3;
    let count = std::env::var("MUSIC_BENCH_TRACKS").map_or(Ok(100_000), |s| s.parse::<usize>())?;
    assert!(
        count >= 4,
        "moving a distinct later track requires at least four entries"
    );
    let _clock = test_ui::test_clock()?;
    let ui = AppWindow::new()?;
    let mut samples = std::collections::BTreeMap::<_, (Vec<Duration>, Vec<u64>)>::new();

    // Each pass starts with a fresh database, one connection and the same operations.
    // With checkpoints disabled, every appended frame is one page plus 24 header bytes.
    for _ in 0..RUNS {
        // A successful save can now bind the live directory to this database.
        // Build each independent fixture outside the timed saves.
        let mut initial = Queue::default();
        initial.replace((0..count).map(track).collect::<Vec<_>>(), Some(0), 0);
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let auto: i64 = db
            .db
            .query_row("PRAGMA wal_autocheckpoint=0", [], |r| r.get(0))?;
        assert_eq!(auto, 0);
        let page_size =
            db.db
                .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))? as u64;
        let wal = dir.path().join("library.sqlite-wal");
        let wal_bytes = || std::fs::metadata(&wal).map(|m| m.len().saturating_sub(32));
        let mut previous = wal_bytes()?;
        let mut checkpoint = resume::Checkpoint::default();
        let mut save = |operation: &'static str, state: &UiState| -> Result<()> {
            let begin = Instant::now();
            checkpoint.save_changes(&db, &ui, state)?;
            let elapsed = begin.elapsed();
            let current = wal_bytes()?;
            assert!(
                current > previous,
                "expected appended WAL frames for {operation}"
            );
            let bytes = current - previous;
            assert_eq!(bytes % (page_size + 24), 0);
            previous = current;
            let (times, writes) = samples.entry(operation).or_default();
            times.push(elapsed);
            writes.push(bytes);
            Ok(())
        };

        let point = |item| {
            Some(resume::ResumePoint {
                item,
                start: Default::default(),
            })
        };
        let mut state = UiState::new(initial, Default::default(), vec![]);
        state.resume = point(state.queue.items.item(0).as_ref().clone());
        save("1 initial", &state)?;
        state.resume = point(state.queue.advance(true, 0).unwrap());
        save("2 next", &state)?;
        state.queue.push(track(count));
        save("3 append", &state)?;
        state.queue.remove(state.queue.items.len() / 2);
        save("4 remove middle", &state)?;
        assert!(state.queue.play_next(count - 1));
        save("5 move to next", &state)?;
        state.queue.items.item_mut(count / 2).cover = "cover.png".into();
        save("6 edit cover", &state)?;
        state.queue.toggle_shuffle();
        state.queue.prepare_order(42);
        save("7 shuffle on", &state)?;
        state.resume = point(state.queue.advance(true, 42).unwrap());
        save("8 shuffle next", &state)?;
    }

    println!("queue tracks={count}, medians of {RUNS} runs (save only, WAL frame bytes)");
    for (operation, (mut times, mut writes)) in samples {
        times.sort_unstable();
        writes.sort_unstable();
        let ms = times[RUNS / 2].as_secs_f64() * 1000.;
        let bytes = writes[RUNS / 2];
        println!("{operation:<16} {ms:>10.3} ms  WAL {bytes:>12} B");
    }
    Ok(())
}

/// The parent only writes the fixture. Use a fresh child for each measurement
/// so creating the original queue cannot inflate the reader's allocation stats.
#[test]
#[cfg(windows)]
#[ignore = "measures opening an existing 100k queue in fresh processes"]
fn queue_restore() -> Result<()> {
    use music_library::QueueSnapshot;
    use std::process::Command;

    const COUNT: usize = 100_000;
    const CURRENT: usize = 75_007; // final item in a 128-song page
    const FIXTURE: &str = "MUSIC_BENCH_READ_QUEUE";
    if let Some(fixture) = std::env::var_os(FIXTURE) {
        anyhow::ensure!(
            Path::new(&fixture).join(".synthetic-queue").is_file(),
            "invalid benchmark fixture"
        );
        let _clock = test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        memory("before");
        let start = Instant::now();
        let db = Library::open(Path::new(&fixture))?;
        let (mut checkpoint, queue, _) = resume::Checkpoint::restore(&db)?;
        let restored = start.elapsed();
        assert_eq!(queue.items.len(), COUNT);
        assert_eq!(queue.index, Some(CURRENT));
        let shuffled = queue.playback_mode() == music_core::PlaybackMode::Shuffle;
        let mut state = UiState::new(queue, Default::default(), vec![]);
        refresh_queue(&ui, &state);
        let model = ui.get_queue();
        assert_eq!(model.row_count(), COUNT);
        let pos = state.queue.position().unwrap();
        let first_row = model.row_data(pos).unwrap();
        let ready = start.elapsed();
        assert_eq!(first_row.title.as_str(), track(CURRENT).title);
        let window = pos.saturating_sub(10);
        for index in window..window + 20 {
            let i = state.queue.playback_order().nth(index).unwrap();
            assert_eq!(
                model.row_data(index).unwrap().title.as_str(),
                track(i).title
            );
        }
        let visible = start.elapsed();
        memory("visible");
        println!(
            "queue_restore shuffle={shuffled} restore_ms={:.3} ready_ms={:.3} visible_ms={:.3} loaded={}",
            restored.as_secs_f64() * 1000.,
            ready.as_secs_f64() * 1000.,
            visible.as_secs_f64() * 1000.,
            state.queue.items.loaded().count()
        );
        let next = state.queue.playback_order().nth(pos + 1).unwrap();
        assert_eq!(state.queue.advance(true, 42).unwrap(), track(next));
        let far = state.queue.playback_order().next_back().unwrap();
        let start = Instant::now();
        let row = model.row_data(COUNT - 1).unwrap();
        let last = start.elapsed();
        assert_eq!(row.title.as_str(), track(far).title);
        state.queue.push(track(COUNT));
        let start = Instant::now();
        checkpoint.save_changes(&db, &ui, &state)?;
        let save = start.elapsed();
        println!(
            "queue_edit shuffle={shuffled} last_ms={:.3} append_ms={:.3} loaded={}",
            last.as_secs_f64() * 1000.,
            save.as_secs_f64() * 1000.,
            state.queue.items.loaded().count()
        );
        let (_, reopened, _) = resume::Checkpoint::restore(&db)?;
        assert_eq!(reopened.items.len(), COUNT + 1);
        assert_eq!(*reopened.items.item(0), track(0));
        assert_eq!(*reopened.items.item(CURRENT), track(CURRENT));
        assert_eq!(*reopened.items.item(COUNT), track(COUNT));
        assert_eq!(reopened.index, Some(next));
        return Ok(());
    }

    for shuffled in [false, true] {
        let dir = tempfile::tempdir()?;
        {
            let db = Library::open(dir.path())?;
            let mut queue = Queue::default();
            queue.replace(
                (0..COUNT).map(track).collect::<music_core::QueueItems>(),
                Some(CURRENT),
                0,
            );
            if shuffled {
                queue.toggle_shuffle();
                queue.prepare_order(42);
            }
            db.transaction(|db| QueueSnapshot::default().save(db, &queue))?;
        }
        std::fs::write(dir.path().join(".synthetic-queue"), [])?;
        let status = Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "performance::queue_restore",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE, dir.path())
            .status()?;
        assert!(status.success());
    }
    Ok(())
}

/// Measure one row for every song in a freshly opened queue. The parent
/// creates the fixture so its allocations do not affect the reader process.
#[test]
#[cfg(windows)]
#[ignore = "measures browsing a 100k queue across all persisted pages"]
fn queue_sweep() -> Result<()> {
    use music_library::QueueSnapshot;
    use std::process::Command;
    const COUNT: usize = 100_000;
    const FIXTURE: &str = "MUSIC_BENCH_SWEEP";
    if let Some(path) = std::env::var_os(FIXTURE) {
        let root = Path::new(&path);
        anyhow::ensure!(
            root.join(".synthetic-queue").is_file(),
            "invalid sweep fixture"
        );
        let db = Library::open(root)?;
        let snapshot = db.transaction(QueueSnapshot::load)?;
        let mut queue = snapshot.queue().clone();
        let view = queue.clone();
        assert_eq!(view.items.len(), COUNT);
        memory("restored");
        for pass in 1..=2 {
            let start = Instant::now();
            let mut sum = 0_u64;
            for (i, item) in view.items.iter().enumerate() {
                let n: usize = item.title[5..].parse()?;
                assert_eq!(i, n);
                sum += n as u64;
            }
            let elapsed = start.elapsed();
            assert_eq!(sum, (COUNT * (COUNT - 1) / 2) as u64);
            let loaded = queue.items.loaded().count();
            println!(
                "sweep pass={pass} ms={:.3} resident={loaded}",
                elapsed.as_secs_f64() * 1000.
            );
            memory(&format!("pass{pass}"));
        }
        let mut times = Vec::new();
        for i in (0..128).map(|n| n * 128) {
            let begin = Instant::now();
            let item = view.items.get(i).unwrap();
            times.push(begin.elapsed());
            assert_eq!(item.title, track(i).title);
        }
        times.sort_unstable();
        println!(
            "revisit_us={:.3}",
            times[times.len() / 2].as_secs_f64() * 1e6
        );
        // The original directory and the UI view stay alive during eviction.
        queue.items.item_mut(128).cover = "edited.png".into();
        for i in (512..COUNT).step_by(128) {
            assert_eq!(queue.items.get(i).unwrap().title, track(i).title);
        }
        assert!(view.items.get(128).unwrap().cover.is_empty());
        db.write_transaction(|db| snapshot.save(db, &queue))?;
        let reopened = db.transaction(QueueSnapshot::load)?;
        assert_eq!(reopened.queue().items.get(128).unwrap().cover, "edited.png");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    {
        let db = Library::open(dir.path())?;
        let mut queue = Queue::default();
        queue.replace(
            (0..COUNT).map(track).collect::<music_core::QueueItems>(),
            Some(0),
            0,
        );
        db.write_transaction(|db| QueueSnapshot::default().save(db, &queue))?;
    }
    std::fs::write(dir.path().join(".synthetic-queue"), [])?;
    let status = Command::new(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "performance::queue_sweep",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(FIXTURE, dir.path())
        .status()?;
    assert!(status.success());
    Ok(())
}

/// The prefetch reader runs first, in a separate process, on the unedited fixture.
/// Keep the edited view alive across commit to detect cache retention by snapshots.
#[test]
#[cfg(windows)]
#[ignore = "measures queue commit memory and sequential page waits in fresh processes"]
fn queue_commit_prefetch() -> Result<()> {
    use music_library::QueueSnapshot;
    use std::process::Command;

    const COUNT: usize = 100_000;
    const PAGE: usize = QueuePage::SIZE;
    const FIXTURE: &str = "MUSIC_BENCH_COMMIT_QUEUE";
    const MODE: &str = "MUSIC_BENCH_COMMIT_MODE";
    let Some(path) = std::env::var_os(FIXTURE) else {
        let dir = tempfile::tempdir()?;
        {
            let db = Library::open(dir.path())?;
            let mut queue = Queue::default();
            queue.replace((0..COUNT).map(track).collect::<QueueItems>(), Some(0), 0);
            db.write_transaction(|db| QueueSnapshot::default().save(db, &queue))?;
        }
        std::fs::write(dir.path().join(".synthetic-queue"), [])?;
        for mode in ["prefetch", "commit"] {
            let status = Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "performance::queue_commit_prefetch",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(FIXTURE, dir.path())
                .env(MODE, mode)
                .status()?;
            assert!(status.success(), "{mode} child failed");
        }
        return Ok(());
    };

    let root = Path::new(&path);
    anyhow::ensure!(
        root.join(".synthetic-queue").is_file(),
        "invalid queue fixture"
    );
    let db = Library::open(root)?;
    let snapshot = db.transaction(QueueSnapshot::load)?;
    let mut queue = snapshot.queue().clone();
    assert_eq!(queue.items.len(), COUNT);
    assert_eq!(queue.index, Some(0));
    let mode = std::env::var(MODE)?;
    if mode == "prefetch" {
        const PAGES: usize = 256;
        const READS: usize = 8;
        let view = queue.clone();
        let mut waits = Vec::with_capacity(PAGES);
        let mut hits = 0;
        let mut gaps = Duration::ZERO;
        // Page zero is the startup page. Time only the following boundaries.
        for page in 0..=PAGES {
            let first = page * PAGE;
            if page > 0 {
                let pause = Instant::now();
                std::thread::sleep(Duration::from_millis(2));
                gaps += pause.elapsed();
                hits += usize::from(view.items.is_loaded(first));
            }
            let begin = Instant::now();
            let item = view.items.get(first).unwrap();
            let wait = begin.elapsed();
            if page > 0 {
                waits.push(wait);
            }
            assert_eq!(*item, track(first));
            for i in first + 1..first + READS {
                assert_eq!(*view.items.item(i), track(i));
            }
        }
        waits.sort_unstable();
        let median = (waits[PAGES / 2 - 1] + waits[PAGES / 2]) / 2;
        let p95 = waits[(95 * PAGES).div_ceil(100) - 1];
        println!(
            "queue_prefetch pages={PAGES} reads_per_page={READS} gap_ms={:.3} hits={hits} median_us={:.3} p95_us={:.3}",
            gaps.as_secs_f64() * 1000. / PAGES as f64,
            median.as_secs_f64() * 1e6,
            p95.as_secs_f64() * 1e6,
        );
        return Ok(());
    }

    assert_eq!(mode, "commit");
    let report = |stage: &str, queue: &Queue| {
        let resident = queue.items.loaded().count();
        println!("queue_commit stage={stage} resident={resident}");
        memory(stage);
    };
    report("restored", &queue);
    for i in (0..COUNT).step_by(PAGE) {
        queue.items.item_mut(i).cover = "edited.png".into();
    }
    let view = queue.clone();
    report("edited", &queue);
    let begin = Instant::now();
    let saved = db.write_transaction(|db| snapshot.save(db, &queue))?;
    let save = begin.elapsed();
    report("saved", &queue);

    // No pauses on this pass. Check every row through the pre-commit view.
    let begin = Instant::now();
    for (i, item) in view.items.iter().enumerate() {
        assert_eq!(i, item.title[5..].parse::<usize>()?);
        let cover = if i % PAGE == 0 { "edited.png" } else { "" };
        assert_eq!(item.cover, cover);
    }
    let reread = begin.elapsed();
    report("reread", &queue);
    println!(
        "queue_commit tracks={COUNT} edits={} save_ms={:.3} reread_ms={:.3}",
        COUNT.div_ceil(PAGE),
        save.as_secs_f64() * 1000.,
        reread.as_secs_f64() * 1000.,
    );
    std::hint::black_box((&snapshot, &view, &saved));

    // Verify persistence independently after recording memory and elapsed times.
    let reopened = Library::open(root)?.transaction(QueueSnapshot::load)?;
    assert_eq!(reopened.queue().index, Some(0));
    assert_eq!(reopened.queue().items.len(), COUNT);
    for (i, item) in reopened.queue().items.iter().enumerate() {
        let mut expected = track(i);
        if i % PAGE == 0 {
            expected.cover = "edited.png".into();
        }
        assert_eq!(*item, expected);
    }
    Ok(())
}

/// Clone a checkpointed fixture after closing all handles. Each child starts
/// with the same rows and its own cold process, connection and page cache.
#[test]
#[cfg(windows)]
#[ignore = "measures 100k queue edits, commits and evicted-page reads in fresh processes"]
fn queue_bulk_edit() -> Result<()> {
    use music_library::QueueSnapshot;
    use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom};
    use std::{fs, process::Command};

    const COUNT: usize = 100_000;
    const PAGE: usize = QueuePage::SIZE;
    const FIXTURE: &str = "MUSIC_BENCH_BULK_QUEUE";
    const MODES: [&str; 4] = ["sparse", "all", "remove", "random"];
    let Some(path) = std::env::var_os(FIXTURE) else {
        let dir = tempfile::tempdir()?;
        {
            let db = Library::open(dir.path())?;
            let mut queue = Queue::default();
            queue.replace((0..COUNT).map(track).collect::<QueueItems>(), Some(0), 0);
            db.write_transaction(|db| QueueSnapshot::default().save(db, &queue))?;
            let busy: i64 = db
                .db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
            assert_eq!(busy, 0);
        }
        for mode in MODES {
            let child = tempfile::tempdir()?;
            fs::copy(
                dir.path().join("library.sqlite"),
                child.path().join("library.sqlite"),
            )?;
            fs::write(child.path().join(".synthetic-queue"), mode)?;
            let status = Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "performance::queue_bulk_edit",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(FIXTURE, child.path())
                .status()?;
            assert!(status.success(), "{mode} child failed");
        }
        return Ok(());
    };

    let root = Path::new(&path);
    let mode = fs::read_to_string(root.join(".synthetic-queue"))?;
    let mode = mode.as_str();
    anyhow::ensure!(MODES.contains(&mode), "invalid bulk fixture");
    let db = Library::open(root)?;
    let snapshot = db.transaction(QueueSnapshot::load)?;
    let mut queue = snapshot.queue().clone();
    assert_eq!(queue.items.len(), COUNT);
    assert_eq!(queue.index, Some(0));
    let remove = mode == "remove";
    let original = |i: usize| if remove { i + 1 + i / (PAGE - 1) } else { i };

    // Read every page before sampling. Shuffle physical starts, including
    // short interior pages after deletion, and time only distinct cache misses.
    let random_reads = |items: &QueueItems| {
        const N: usize = 256;
        let mut starts = Vec::new();
        let mut start = 0;
        for page in items.pages() {
            if !items.is_loaded(start) {
                starts.push(start);
            }
            start += page.len();
        }
        starts.shuffle(&mut StdRng::seed_from_u64(42));
        let mut waits = Vec::with_capacity(N);
        for i in starts {
            if items.is_loaded(i) {
                continue;
            }
            let begin = Instant::now();
            let item = items.get(i).unwrap();
            waits.push(begin.elapsed());
            assert_eq!(item.title, track(original(i)).title);
            if waits.len() == N {
                break;
            }
        }
        assert_eq!(waits.len(), N);
        waits.sort_unstable();
        let median = (waits[N / 2 - 1] + waits[N / 2]) / 2;
        let p95 = waits[(95 * N).div_ceil(100) - 1];
        println!(
            "queue_bulk_random mode={mode} samples={N} median_us={:.3} p95_us={:.3}",
            median.as_secs_f64() * 1e6,
            p95.as_secs_f64() * 1e6
        );
    };
    if mode == "random" {
        for i in (0..COUNT).step_by(PAGE) {
            assert_eq!(*queue.items.item(i), track(i));
        }
        random_reads(&queue.items);
        return Ok(());
    }

    let all = mode == "all";
    let edits = if all { COUNT } else { COUNT.div_ceil(PAGE) };
    let rows = if remove { COUNT - edits } else { COUNT };
    let verify = |q: &Queue| -> Result<()> {
        assert_eq!(q.items.len(), rows);
        assert_eq!(q.index, (!remove).then_some(0));
        for (i, item) in q.items.iter().enumerate() {
            let number = item.title.strip_prefix("Song ").unwrap();
            assert_eq!(number.len(), 6);
            assert_eq!(number.parse::<usize>()?, original(i));
            let changed = all || (!remove && i % PAGE == 0);
            assert_eq!(item.cover, if changed { "edited.png" } else { "" });
        }
        Ok(())
    };
    let report = |stage: &str, q: &Queue| {
        let resident = q.items.loaded().count();
        println!("queue_bulk mode={mode} stage={stage} resident={resident}");
        memory(&format!("{mode}.{stage}"));
    };
    let begin = Instant::now();
    if remove {
        for i in (0..COUNT).step_by(PAGE).rev() {
            queue.remove(i);
        }
    } else {
        for i in (0..COUNT).step_by(if all { 1 } else { PAGE }) {
            queue.items.item_mut(i).cover = "edited.png".into();
        }
    }
    let edit = begin.elapsed();
    let view = queue.clone();
    report("edited", &queue);
    let begin = Instant::now();
    let saved = db.write_transaction(|db| snapshot.save(db, &queue))?;
    let save = begin.elapsed();
    report("saved", &queue);
    let begin = Instant::now();
    verify(&view)?;
    let reread = begin.elapsed();
    report("reread", &queue);
    println!(
        "queue_bulk mode={mode} rows={rows} edits={edits} edit_ms={:.3} save_ms={:.3} reread_ms={:.3}",
        edit.as_secs_f64() * 1000.,
        save.as_secs_f64() * 1000.,
        reread.as_secs_f64() * 1000.
    );
    random_reads(&view.items);
    drop((snapshot, queue, view, saved, db));
    let reopened = Library::open(root)?.transaction(QueueSnapshot::load)?;
    verify(reopened.queue())
}

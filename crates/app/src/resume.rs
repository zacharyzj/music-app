use super::*;
use music_library::QueueSnapshot;
use music_player::{PlaybackClock, PlaybackStart};
use serde::{Deserialize, Serialize};

pub(super) const KEY: &str = "playback-resume";

/// Do not make the UI wait for a scan or download holding the SQLite writer lock.
/// Timer saves retry later. Shutdown uses a normal connection with a timeout.
pub(super) fn autosave_connection(root: &Path) -> Result<Library> {
    let db = Library::open(root)?;
    db.db.busy_timeout(Duration::ZERO)?;
    Ok(db)
}

/// The last committed session. Compare the queue before filtering heartbeat
/// recommendations or building JSON, even when the playhead moves every tick.
#[derive(Default)]
pub(super) struct Checkpoint {
    queue: Option<Queue>,
    stored: QueueSnapshot,
    point: Option<Value>,
    location: Option<Value>,
    dark: Option<bool>,
}

impl Checkpoint {
    pub fn restore(db: &Library) -> Result<(Self, Queue, Option<ResumePoint>)> {
        let (stored, point) =
            db.transaction(|db| Ok((QueueSnapshot::load(db)?, ResumePoint::read(db))))?;
        let queue = stored.queue().clone();
        // Capture storage before UiState repairs old shuffle orders and before
        // restoring playback can move the cursor.
        let session = Self {
            queue: Some(queue.clone()),
            stored,
            ..Default::default()
        };
        Ok((session, queue, point))
    }

    pub fn save_changes(&mut self, db: &Library, ui: &AppWindow, state: &UiState) -> Result<()> {
        let point = json!(state.resume);
        let location = json!(navigation::Location::capture(ui, state));
        let dark = ui.get_dark();
        // A moved or replaced queue can have the same length and an identical
        // long prefix. A deep equality check would read every untouched page.
        let queue_changed = self.queue.as_ref().is_none_or(|previous| {
            !previous.items.shares_storage(&state.queue.items) || previous != &state.queue
        });
        let point_changed = self.point.as_ref() != Some(&point);
        let location_changed = self.location.as_ref() != Some(&location);
        let dark_changed = self.dark != Some(dark);
        if !queue_changed && !point_changed && !location_changed && !dark_changed {
            return Ok(());
        }

        // Never publish a new cursor with the previous song's resume point.
        // A failed transaction leaves the checkpoint intact for the next tick.
        let stored = db.write_transaction(|db| {
            let passive_conflict = queue_changed
                && self.queue.as_ref().is_some_and(|old| {
                    old.index == state.queue.index && old.items.len() == state.queue.items.len()
                })
                && !self.stored.is_current(db)?
                && self
                    .queue
                    .as_ref()
                    .is_some_and(|old| old.same_except_covers(&state.queue));
            let stored = (queue_changed && !passive_conflict)
                .then(|| self.stored.save(db, state.saved_queue().as_ref()))
                .transpose()?;
            // An explicit queue edit takes ownership of the whole session.
            // A clock tick alone must never reclaim another player's queue.
            if stored.is_some() || (point_changed && self.stored.is_current(db)?) {
                db.set_serialized(KEY, &point)?;
            }
            if location_changed {
                db.set_serialized(navigation::KEY, &location)?;
            }
            if dark_changed {
                db.set_serialized("dark", &dark)?;
            }
            Ok(stored)
        })?;
        if let Some(stored) = stored {
            self.stored = stored;
        }
        if queue_changed {
            self.queue = Some(state.queue.clone());
        }
        self.point = Some(point);
        self.location = Some(location);
        self.dark = Some(dark);
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ResumePoint {
    pub item: Item,
    #[serde(flatten)]
    pub start: PlaybackStart,
}

impl ResumePoint {
    pub fn read(db: &Library) -> Option<Self> {
        let point: Self = serde_json::from_value(db.get(KEY)).ok()?;
        let item = &point.item;
        if item.kind != "track"
            || item.key.id.is_empty()
            || item.key.source.is_empty()
            || !point.start.position.is_finite()
            || point.start.position < 0.
            || (item.key.source == "local" && !db.path(&item.key.id).ok()?.is_file())
        {
            return None;
        }
        Some(point)
    }

    pub fn restore(
        self,
        ui: &AppWindow,
        state: &mut UiState,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
    ) {
        if !playable(&self.item, &state.plugins) {
            return;
        }
        // Heartbeat saves only favorites. During a recommendation the stored
        // cursor intentionally points elsewhere, so don't search every page.
        let restoring_mix = state.resume_heartbeat.is_some() && self.item.key.source == "netease";
        let queue = &mut state.queue;
        if !restoring_mix
            && queue
                .index
                .and_then(|i| queue.items.get(i))
                .is_none_or(|item| item.key != self.item.key)
        {
            let found = queue
                .items
                .iter()
                .position(|item| item.key == self.item.key);
            if let Some(i) = found {
                queue.select(i);
            }
        }
        play(
            ui,
            state,
            jobs,
            player,
            self.item,
            PlayKind::Resume(self.start),
        );
    }
}

impl UiState {
    pub(super) fn playback_start(&self) -> PlaybackStart {
        if self.previewing {
            return PlaybackStart::default();
        }
        self.resume.as_ref().map(|p| p.start).unwrap_or_default()
    }

    pub(super) fn record_clock(&mut self, clock: PlaybackClock) -> bool {
        if clock.generation != self.play_generation || self.loaded.is_none() {
            return false;
        }
        if !self.previewing
            && let Some(point) = &mut self.resume
        {
            point.start = clock.start;
        }
        self.playing = !clock.start.paused;
        if !self.previewing && self.playing && clock.start.position > 0. {
            if let Some(failed) = &mut self.failed_queue_tracks {
                failed.clear();
            }
            self.heartbeat_resolved();
        }
        true
    }
}

pub(super) fn set_timeline(ui: &AppWindow, position: f64, duration: f64) {
    ui.set_duration(duration as f32);
    if !ui.get_scrubbing() {
        ui.set_position(position as f32);
    }
    let (p, d) = (position as u64, duration as u64);
    ui.set_time_label(format!("{:02}:{:02} / {:02}:{:02}", p / 60, p % 60, d / 60, d % 60).into());
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;

    fn track(source: &str, id: &str) -> Item {
        Item {
            key: ResourceKey {
                source: source.into(),
                id: id.into(),
            },
            kind: "track".into(),
            title: format!("track {id}"),
            duration_ms: 180_000,
            ..Default::default()
        }
    }

    fn saved(db: &Library) -> Result<Queue> {
        Ok(Checkpoint::restore(db)?.1)
    }

    #[test]
    fn initial_autosave_reuses_the_loaded_queue_and_migrates_only_on_change() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let ui = AppWindow::new()?;
        let mut legacy = Queue::default();
        legacy.replace(vec![track("local", "A"), track("local", "B")], Some(0), 0);
        db.set_serialized("queue", &legacy)?;
        let (mut checkpoint, restored, _) = Checkpoint::restore(&db)?;
        let mut state = UiState::new(restored, Default::default(), vec![]);
        let autosave = autosave_connection(dir.path())?;
        checkpoint.save_changes(&autosave, &ui, &state)?;
        assert_eq!(db.get("queue"), json!(legacy));
        state.queue.select(1);
        checkpoint.save_changes(&autosave, &ui, &state)?;
        assert!(db.get("queue").is_null());
        let (mut checkpoint, restored, _) = Checkpoint::restore(&db)?;
        assert_eq!(restored, state.queue);
        let state = UiState::new(restored, Default::default(), vec![]);
        let before = db.get("queue-v2");
        checkpoint.save_changes(&autosave, &ui, &state)?;
        assert_eq!(db.get("queue-v2"), before);
        Ok(())
    }

    #[test]
    fn stale_clock_cannot_split_another_players_queue_and_resume_point() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let other = Library::open(dir.path())?;
        let ui = AppWindow::new()?;
        let session = |id: &str| {
            let item = track("plugin", id);
            let mut s = UiState::new(Queue::default(), Default::default(), vec![]);
            s.queue.replace(vec![item.clone()], Some(0), 0);
            s.resume = Some(ResumePoint {
                item,
                start: PlaybackStart::default(),
            });
            s
        };
        let mut first = Checkpoint::default();
        let mut a = session("A");
        first.save_changes(&db, &ui, &a)?;
        let b = session("B");
        Checkpoint::default().save_changes(&other, &ui, &b)?;
        a.resume.as_mut().unwrap().start.position = 10.;
        first.save_changes(&db, &ui, &a)?;
        assert_eq!(saved(&db)?, b.queue);
        assert_eq!(db.get(KEY), json!(b.resume));
        a.queue.items.item_mut(0).cover = "late.png".into();
        first.save_changes(&db, &ui, &a)?;
        assert_eq!(saved(&db)?, b.queue);
        assert_eq!(db.get(KEY), json!(b.resume));
        a.queue.push(track("plugin", "C"));
        first.save_changes(&db, &ui, &a)?;
        assert_eq!(saved(&other)?, a.queue);
        assert_eq!(other.get(KEY), json!(a.resume));
        Ok(())
    }

    #[test]
    fn autosave_retries_after_a_concurrent_writer_releases_the_database() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let dir = tempfile::tempdir()?;
        let writer = Library::open(dir.path())?;
        let db = autosave_connection(dir.path())?;
        let ui = AppWindow::new()?;
        let state = UiState::new(Queue::default(), Default::default(), vec![]);
        let mut checkpoint = Checkpoint::default();
        writer.db.execute_batch("BEGIN IMMEDIATE")?;
        assert!(checkpoint.save_changes(&db, &ui, &state).is_err());
        writer.db.execute_batch("COMMIT")?;
        assert!(writer.get("queue").is_null());
        checkpoint.save_changes(&db, &ui, &state)?;
        assert_eq!(saved(&writer)?, state.queue);
        Ok(())
    }

    #[test]
    fn checkpoint_skips_unchanged_values_and_retries_the_whole_session_after_rollback() -> Result<()>
    {
        let _clock = crate::test_ui::test_clock()?;
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let ui = AppWindow::new()?;
        let mut s = UiState::new(Queue::default(), Default::default(), vec![]);
        let mut checkpoint = Checkpoint::default();
        let first = track("plugin", "1");
        let second = track("plugin", "2");
        s.queue
            .replace(vec![first.clone(), second.clone()], Some(0), 0);
        db.set(KEY, json!({"stale":true}))?;
        checkpoint.save_changes(&db, &ui, &s)?;
        assert!(db.get(KEY).is_null());
        assert_eq!(saved(&db)?, s.queue);
        let initial = db.db.total_changes();
        checkpoint.save_changes(&db, &ui, &s)?;
        assert_eq!(db.db.total_changes(), initial);

        s.resume = Some(ResumePoint {
            item: first,
            start: PlaybackStart {
                position: 42.,
                paused: true,
            },
        });
        checkpoint.save_changes(&db, &ui, &s)?;
        assert_eq!(db.db.total_changes(), initial + 1);
        assert_eq!(db.get(KEY), json!(s.resume));

        db.db.execute_batch(
            "CREATE TEMP TRIGGER reject_resume BEFORE UPDATE ON kv
             WHEN NEW.key = 'playback-resume' BEGIN SELECT RAISE(ABORT, 'test'); END;",
        )?;
        s.queue.select(1);
        s.queue.push(track("plugin", "3"));
        s.resume = Some(ResumePoint {
            item: second,
            start: PlaybackStart::default(),
        });
        assert!(checkpoint.save_changes(&db, &ui, &s).is_err());
        assert_eq!(saved(&db)?.index, Some(0));
        assert_eq!(saved(&db)?.items.len(), 2);
        assert_eq!(db.get(KEY)["item"]["key"]["id"], "1");

        db.db.execute_batch("DROP TRIGGER reject_resume;")?;
        checkpoint.save_changes(&db, &ui, &s)?;
        assert_eq!(saved(&db)?, s.queue);
        assert_eq!(db.get(KEY), json!(s.resume));

        let restored = saved(&db)?;
        assert_eq!(restored, s.queue);
        s.queue.items.item_mut(1).cover = "updated.png".into();
        assert_ne!(checkpoint.queue.as_ref(), Some(&s.queue));
        checkpoint.save_changes(&db, &ui, &s)?;
        assert_eq!(saved(&db)?, s.queue);
        assert!(restored.items.item(1).cover.is_empty());
        Ok(())
    }

    #[test]
    fn restore_uses_the_played_source_and_ignores_outdated_clocks_and_previews() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let song = track("plugin", "7");
        let queue_song = track("local", "7");
        let mut queue = Queue::default();
        queue.items.push(queue_song);
        queue.index = Some(0);
        let ui = AppWindow::new()?;
        let plugin = serde_json::from_value(
            json!({"id":"plugin","name":"测试源","version":"1","abi":2,"capabilities":[],"network":[],"media":[]}),
        )?;
        let mut state = UiState::new(queue, Default::default(), vec![(plugin, true)]);
        let (jobs, rx) = mpsc::channel();
        let (commands, _engine) = mpsc::channel();
        assert!(ResumePoint::read(&db).is_none()); // Existing installations have only a queue.
        let start = PlaybackStart {
            position: 41.75,
            paused: true,
        };
        db.set(
            KEY,
            json!(ResumePoint {
                item: song.clone(),
                start
            }),
        )?;
        let point = ResumePoint::read(&db).unwrap();
        point.restore(&ui, &mut state, &jobs, &commands);
        let resolve = rx.try_iter().find(|j| j.request.op == "resolve").unwrap();
        assert_eq!(
            (resolve.source.as_str(), resolve.request.args["id"].as_str()),
            ("plugin", Some("7"))
        );
        assert_eq!(ui.get_position(), 41.75);
        state.stream_started(&ui, song.key.clone());
        assert!(!ui.get_playing());
        let generation = state.play_generation;
        let playing = PlaybackStart {
            position: 52.25,
            paused: false,
        };
        let clock = PlaybackClock {
            generation,
            start: playing,
            duration: 180.,
        };
        assert!(!state.record_clock(PlaybackClock {
            generation: generation - 1,
            ..clock
        }));
        assert_eq!(state.playback_start(), start);
        assert!(state.record_clock(clock));
        assert_eq!(state.playback_start(), playing);

        let preview = track("plugin", "9");
        play(
            &ui,
            &mut state,
            &jobs,
            &commands,
            preview.clone(),
            PlayKind::Preview,
        );
        state.stream_started(&ui, preview.key);
        assert!(state.record_clock(PlaybackClock {
            generation: state.play_generation,
            start: PlaybackStart {
                position: 2.,
                paused: false
            },
            ..clock
        }));
        state.playback_ended(&ui, &jobs, &commands);
        let saved = state.resume.clone().unwrap();
        assert_eq!(saved.item.key, song.key);
        assert_eq!(saved.start, playing);
        saved.restore(&ui, &mut state, &jobs, &commands);
        state.stream_started(&ui, song.key);
        state.playback_ended(&ui, &jobs, &commands);
        assert!(state.resume.is_none());
        Ok(())
    }

    #[test]
    fn automatic_failures_try_each_available_recording_once() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let (jobs, rx) = mpsc::channel();
        let (commands, _engine) = mpsc::channel();
        for mode_steps in 0..4 {
            let first = track("local", "a");
            let second = track("local", "b");
            let mut queue = Queue::default();
            for _ in 0..mode_steps {
                queue.cycle_playback_mode();
            }
            queue.items = vec![
                first.clone(),
                track("disabled", "c"),
                first.clone(),
                second.clone(),
            ]
            .into();
            queue.index = Some(0);
            let mut state = UiState::new(queue, Default::default(), vec![]);
            play(&ui, &mut state, &jobs, &commands, first, PlayKind::Queue);
            let first_load = state.play_generation;
            state.track_failed(&ui, &jobs, &commands, first_load, "音乐源未返回播放地址");
            assert_eq!(state.queue.index, Some(3));
            let second_load = state.play_generation;
            state.stream_started(&ui, second.key);
            state.track_failed(&ui, &jobs, &commands, first_load, "上一首的延迟错误");
            assert!(ui.get_playing());
            // Obtaining a URL alone must not clear the first failure.
            state.track_failed(&ui, &jobs, &commands, second_load, "无法解码");
            let ids: Vec<_> = rx
                .try_iter()
                .filter(|j| j.request.op == "resolve")
                .map(|j| j.request.args["id"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(ids, ["a", "b"]);
            assert!(ui.get_status().contains("无法解码"));
            assert!(ui.get_status().contains("没有可继续播放的歌曲"));
            assert!(!ui.get_playing() && state.resume.is_none());
        }
        Ok(())
    }

    #[test]
    fn failed_manual_play_preview_and_paused_playback_keep_the_queue_cursor() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let first = track("local", "a");
        let second = track("local", "b");
        let mut queue = Queue::default();
        queue.items = vec![first.clone(), second.clone()].into();
        queue.index = Some(0);
        let mut state = UiState::new(queue, Default::default(), vec![]);
        let (jobs, rx) = mpsc::channel();
        let (commands, _engine) = mpsc::channel();
        let saved = PlaybackStart {
            position: 37.,
            paused: true,
        };
        for kind in [
            PlayKind::Audio,
            PlayKind::Resume(saved),
            PlayKind::Preview,
            PlayKind::Queue,
        ] {
            let item = if kind == PlayKind::Preview {
                second.clone()
            } else {
                first.clone()
            };
            play(&ui, &mut state, &jobs, &commands, item.clone(), kind);
            if kind == PlayKind::Queue {
                state.stream_started(&ui, item.key);
                state.toggle_pause(&ui, &commands);
            }
            let generation = state.play_generation;
            state.track_failed(&ui, &jobs, &commands, generation, "本次无法播放");
            assert_eq!(
                rx.try_iter().filter(|j| j.request.op == "resolve").count(),
                1
            );
            assert_eq!(state.queue.index, Some(0));
            let point = state.resume.as_ref().unwrap();
            assert_eq!(point.item.key, first.key);
            assert!(point.start.paused);
            if matches!(kind, PlayKind::Preview | PlayKind::Resume(_)) {
                assert_eq!(point.start, saved);
            }
        }
        Ok(())
    }

    #[test]
    fn missing_files_disabled_sources_and_invalid_positions_do_not_autoplay() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        for (song, position) in [
            (track("local", "missing"), 12.),
            (track("plugin", "1"), -1.),
        ] {
            db.set(
                KEY,
                json!(ResumePoint {
                    item: song,
                    start: PlaybackStart {
                        position,
                        paused: false
                    }
                }),
            )?;
            assert!(ResumePoint::read(&db).is_none());
        }
        let ui = AppWindow::new()?;
        let plugin = serde_json::from_value(
            json!({"id":"plugin","name":"测试源","version":"1","abi":2,"capabilities":[],"network":[],"media":[]}),
        )?;
        let mut state = UiState::new(Queue::default(), Default::default(), vec![(plugin, false)]);
        let (jobs, rx) = mpsc::channel();
        let (commands, _engine) = mpsc::channel();
        ResumePoint {
            item: track("plugin", "1"),
            start: PlaybackStart::default(),
        }
        .restore(&ui, &mut state, &jobs, &commands);
        assert!(rx.try_recv().is_err() && state.now_playing.is_none());
        Ok(())
    }
}

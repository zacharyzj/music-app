use super::*;

pub(super) fn refresh_queue(ui: &AppWindow, state: &UiState) {
    // The list may request rows synchronously while UiState is mutably borrowed.
    // Capture a cheap snapshot instead of borrowing state from a Slint callback.
    let queue = state.queue.clone();
    let plugins = state.plugins.clone();
    let covers = state.queue_covers.clone();
    ui.set_queue(ModelRc::new(slint::ModelExt::map(
        queue.items.len(),
        move |pos| {
            let i = queue
                .playback_order()
                .nth(pos as usize)
                .expect("model index");
            let item = queue.items.item(i);
            let mut entry = row(&item, &plugins);
            if let Some(path) = covers.resolve(&item) {
                entry.cover = image_path(&path);
            }
            entry
        },
    )));
    state.update_queue_markers(ui);
}

impl UiState {
    // After a preview or a heartbeat recommendation the cursor can point to
    // a different song. Only the row marked as playing may stop the engine.
    fn playing_queue_index(&self) -> Option<usize> {
        self.queue.index.filter(|&i| {
            !self.previewing
                && self
                    .now_playing
                    .as_ref()
                    .is_some_and(|t| t.key == self.queue.items.item(i).key)
        })
    }

    fn update_queue_markers(&self, ui: &AppWindow) {
        let queue = &self.queue;
        let current = self
            .playing_queue_index()
            .and_then(|i| queue.position_of(i));
        // A disabled source can occupy the entire remaining queue. Limit this
        // visual hint to one cold page. Actual playback still searches to the end.
        // Only the immediate candidate may trigger a read. Repeated cover
        // callbacks for the same song must not progressively read more pages.
        let next = queue
            .next_candidates(true)
            .enumerate()
            .take_while(|&(step, i)| step == 0 || queue.items.is_loaded(i))
            .map(|(_, i)| i)
            .find(|&i| playable(&queue.items.peek(i), &self.plugins))
            .and_then(|next| queue.position_of(next));
        ui.set_queue_index(current.map_or(-1, |i| i as i32));
        ui.set_queue_next(next.map_or(-1, |i| i as i32));
    }

    pub(super) fn sync_queue_cursor(&self, ui: &AppWindow) {
        // A rollover or manual selection creates a new round, even if the cursor was already first.
        if self.queue.playback_mode() == PlaybackMode::Shuffle && self.queue.position() == Some(0) {
            refresh_queue(ui, self);
        } else {
            self.update_queue_markers(ui);
        }
    }

    pub(super) fn play_next_from_page(&mut self, ui: &AppWindow, item: Item) {
        if !self.on_heartbeat_page(ui) {
            self.stop_heartbeat(ui);
        }
        // Prefer moving an upcoming copy over a previously played entry.
        let start = self.queue.position().map_or(0, |pos| pos + 1);
        let existing = self
            .queue
            .playback_order()
            .skip(start)
            .chain(self.queue.playback_order().take(start))
            .find(|&i| {
                let existing = self.queue.items.item(i);
                existing.key == item.key && playable(&existing, &self.plugins)
            });
        let index = existing.unwrap_or_else(|| {
            self.queue.push(item);
            self.queue.items.len() - 1
        });
        self.schedule_next(ui, index);
    }

    fn schedule_next(&mut self, ui: &AppWindow, index: usize) {
        let title = self.queue.items.item(index).title.clone();
        if self.queue.play_next(index) {
            self.protect_heartbeat_next(true);
            refresh_queue(ui, self);
            ui.invoke_notify_row(format!("下一首播放《{title}》").into());
        } else {
            ui.invoke_notify_row("已是当前歌曲".into());
        }
    }

    fn remove_queue_entry(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
        index: usize,
    ) {
        if !self.queue.items.is_readable(index) {
            return;
        }
        if self.queue.index == Some(index) {
            self.protect_heartbeat_next(false);
            if self.playing_queue_index() == Some(index) {
                let _ = player.send(Command::Stop);
                self.play_generation += 1;
                self.loaded = None;
                self.playing = false;
                ui.set_playing(false);
                self.clear_now_playing(ui);
            } else if self
                .resume
                .as_ref()
                .is_some_and(|point| point.item.key == self.queue.items.item(index).key)
            {
                // A preview retains the pre-preview resume point until that row is removed.
                self.resume = None;
            }
        }
        self.queue.remove(index);
        if self.heartbeat.is_some()
            && !self.queue.items.has_unloaded()
            && self.queue.items.iter().all(|t| t.heartbeat_recommendation)
        {
            self.stop_heartbeat(ui);
        } else {
            self.request_heartbeat(jobs);
            refresh_queue(ui, self);
        }
    }
}

pub(super) fn install(
    ui: &AppWindow,
    state: Rc<RefCell<UiState>>,
    jobs: mpsc::Sender<Job>,
    player: mpsc::Sender<Command>,
) {
    let weak = ui.as_weak();
    ui.on_queue_action(move |row, action| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        let Some(i) = s.queue.playback_order().nth(row as usize) else {
            return;
        };
        if action == "remove" {
            s.remove_queue_entry(&ui, &jobs, &player, i);
            return;
        }
        let item = s.queue.items.item(i);
        if !playable(&item, &s.plugins) {
            return;
        }
        let kind = match action.as_str() {
            "play-next" => return s.schedule_next(&ui, i),
            "play" => PlayKind::Audio,
            "video" if has_capability(&s.plugins, &item.key.source, "video") => PlayKind::Video,
            _ => return,
        };
        s.select_queue_track(i);
        play(
            &ui,
            &mut s,
            &jobs,
            &player,
            Arc::unwrap_or_clone(item),
            kind,
        );
    });
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;

    #[test]
    fn restored_queue_defers_hidden_rows_even_when_the_next_source_is_disabled() -> Result<()> {
        const COUNT: usize = 2 * QueuePage::CACHE_PAGES * QueuePage::SIZE;
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let dir = tempfile::tempdir()?;
        let db = Library::open(dir.path())?;
        let track = |i: usize| Item {
            key: ResourceKey {
                source: if i == 0 || i == COUNT - 1 {
                    "netease"
                } else {
                    "disabled"
                }
                .into(),
                id: i.to_string(),
            },
            kind: "track".into(),
            title: i.to_string(),
            ..Default::default()
        };
        let mut queue = Queue::default();
        queue.replace((0..COUNT).map(track).collect::<QueueItems>(), Some(0), 0);
        let mut initial = UiState::new(queue, Default::default(), vec![]);
        initial.resume = Some(resume::ResumePoint {
            item: track(0),
            start: PlaybackStart::default(),
        });
        resume::Checkpoint::default().save_changes(&db, &ui, &initial)?;
        let (mut checkpoint, queue, point) = resume::Checkpoint::restore(&db)?;
        let plugin = serde_json::from_value(
            json!({"id":"netease","name":"测试源","version":"1","abi":2,"capabilities":[],"network":[],"media":[]}),
        )?;
        let mut s = UiState::new(queue, Default::default(), vec![(plugin, true)]);
        let (jobs, _requests) = mpsc::channel();
        let (player, _commands) = mpsc::channel();
        point.unwrap().restore(&ui, &mut s, &jobs, &player);
        refresh_queue(&ui, &s);
        assert_eq!(ui.get_queue().row_count(), COUNT);
        assert_eq!(ui.get_queue_index(), 0);
        assert_eq!(ui.get_queue().row_data(0).unwrap().title, "0");

        let path = dir.path().join("cover.png");
        image::DynamicImage::new_rgb8(17, 19).save(&path)?;
        let last = track(COUNT - 1);
        s.apply_covers(
            &ui,
            std::iter::once((
                covers::CoverKey::Item(last.key.clone()),
                path.to_string_lossy().into_owned(),
                1,
            )),
            2,
        );
        checkpoint.save_changes(&db, &ui, &s)?;
        for _ in 0..40 {
            refresh_queue(&ui, &s);
        }
        assert!(!s.queue.items.is_loaded(COUNT - 1));
        let row = ui.get_queue().row_data(COUNT - 1).unwrap();
        assert_eq!(row.cover.size().width, 17);
        assert_eq!(row.title.as_str(), last.title);
        assert!(s.queue.items.loaded().count() < COUNT / 2);

        // A cover for an already decoded page must not turn it into a dirty
        // edit. Keep both the Slint model and the checkpoint alive during eviction.
        let early = QueuePage::SIZE;
        let model = ui.get_queue();
        assert_eq!(model.row_data(early).unwrap().cover.size().width, 0);
        let old = Arc::downgrade(&s.queue.items.item(early));
        let before = s.queue.items.clone();
        s.apply_covers(
            &ui,
            std::iter::once((
                covers::CoverKey::Item(track(early).key),
                path.to_string_lossy().into_owned(),
                1,
            )),
            2,
        );
        assert!(s.queue.items.shares_storage(&before));
        assert_eq!(
            ui.get_queue().row_data(early).unwrap().cover.size().width,
            17
        );
        checkpoint.save_changes(&db, &ui, &s)?;

        // The marker has a read budget, but skipping unavailable tracks does not.
        let next = s.advance_track(true).unwrap();
        assert_eq!(next.key, last.key);
        play(&ui, &mut s, &jobs, &player, next, PlayKind::Queue);
        assert_eq!(ui.get_now_cover().size().width, 17);
        assert!(old.upgrade().is_none());
        assert!(!s.queue.items.is_loaded(early));
        let reloaded = model.row_data(early).unwrap();
        assert_eq!(reloaded.title.as_str(), early.to_string());
        assert_eq!(reloaded.cover.size().width, 17);
        Ok(())
    }

    #[test]
    fn removing_the_cursor_only_stops_the_playing_row_and_forgets_its_resume_point() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let (jobs, _requests) = mpsc::channel();
        let (player, commands) = mpsc::channel();
        let track = |source: &str| Item {
            key: ResourceKey {
                source: source.into(),
                id: "1".into(),
            },
            kind: "track".into(),
            ..Default::default()
        };
        let queued = track("local");
        let other = track("netease");
        for (previewing, playing, saved, stop, forget) in [
            (false, &queued, &queued, true, true),
            (true, &other, &queued, false, true),
            (false, &other, &other, false, false),
        ] {
            let mut s = UiState::new(Queue::default(), Default::default(), vec![]);
            s.queue
                .replace(vec![queued.clone(), queued.clone()], Some(1), 0);
            s.now_playing = Some(playing.clone());
            s.loaded = Some(playing.key.clone());
            s.playing = true;
            s.previewing = previewing;
            s.resume = Some(resume::ResumePoint {
                item: saved.clone(),
                start: PlaybackStart::default(),
            });
            s.remove_queue_entry(&ui, &jobs, &player, 0);
            assert!(s.playing && s.resume.is_some() && commands.try_recv().is_err());
            assert_eq!(ui.get_queue_index(), if stop { 0 } else { -1 });
            s.remove_queue_entry(&ui, &jobs, &player, 0);
            assert_eq!(s.resume.is_none(), forget);
            assert_eq!(s.loaded.is_none(), stop);
            assert_eq!(!s.playing, stop);
            assert_eq!(matches!(commands.try_recv(), Ok(Command::Stop)), stop);
        }
        Ok(())
    }

    #[test]
    fn displayed_shuffle_rows_drive_play_next_remove_play_and_rollover() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut s = UiState::new(Queue::default(), Default::default(), vec![]);
        s.items = (0..7)
            .map(|i| Item {
                key: ResourceKey {
                    source: "local".into(),
                    id: i.to_string(),
                },
                title: i.to_string(),
                kind: "track".into(),
                ..Default::default()
            })
            .collect();
        let current = s.items[4].clone();
        s.queue.toggle_shuffle();
        s.replace_queue_from_page(Some(&current.key));
        s.now_playing = Some(current.clone());
        s.loaded = Some(current.key.clone());
        s.playing = true;
        refresh_queue(&ui, &s);
        let row = |i| ui.get_queue().row_data(i).unwrap().title.to_string();
        assert_eq!(row(0), "4");
        assert_eq!((ui.get_queue_index(), ui.get_queue_next()), (0, 1));
        let target = s.items[2].clone();
        s.play_next_from_page(&ui, target.clone());
        s.play_next_from_page(&ui, target);
        assert_eq!(row(1), "2");
        assert_eq!(s.queue.items.len(), 7);
        assert_eq!(s.items[2].title, "2");

        let (jobs, rx) = mpsc::channel();
        let (player, commands) = mpsc::channel();
        let state = Rc::new(RefCell::new(s));
        install(&ui, state.clone(), jobs.clone(), player.clone());
        let target = row(5);
        ui.invoke_queue_action(5, "play-next".into());
        assert_eq!(row(1), target);
        assert_eq!(row(2), "2");
        ui.invoke_queue_action(2, "remove".into());
        assert_eq!(ui.get_queue().row_count(), 6);
        assert_eq!(row(1), target);
        assert!(state.borrow().playing && commands.try_recv().is_err());
        assert_eq!(state.borrow().loaded, Some(current.key));
        state.borrow_mut().playback_ended(&ui, &jobs, &player);
        assert_eq!(state.borrow().now_playing.as_ref().unwrap().title, target);
        assert_eq!((ui.get_queue_index(), ui.get_queue_next()), (1, 2));
        let last = row(5);
        ui.invoke_queue_action(5, "play".into());
        assert_eq!(state.borrow().now_playing.as_ref().unwrap().title, last);
        assert_eq!((ui.get_queue_index(), ui.get_queue_next()), (0, 1));
        assert_eq!(row(0), last);
        let next = row(1);
        state.borrow_mut().playback_ended(&ui, &jobs, &player);
        assert_eq!((ui.get_queue_index(), ui.get_queue_next()), (1, 2));
        assert_eq!(state.borrow().now_playing.as_ref().unwrap().title, next);
        assert_eq!(row(0), last);
        for _ in 0..4 {
            state.borrow_mut().playback_ended(&ui, &jobs, &player);
        }
        let previous = row(5);
        assert_eq!((ui.get_queue_index(), ui.get_queue_next()), (5, -1));
        state.borrow_mut().playback_ended(&ui, &jobs, &player);
        assert_eq!((ui.get_queue_index(), ui.get_queue_next()), (0, 1));
        assert_ne!(row(0), previous);
        assert_eq!(state.borrow().now_playing.as_ref().unwrap().title, row(0));
        assert_eq!(
            rx.try_iter().filter(|j| j.request.op == "resolve").count(),
            8
        );
        Ok(())
    }
}

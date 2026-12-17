use super::*;

pub(super) fn refresh_queue(ui: &AppWindow, state: &UiState) {
    ui.set_queue(ModelRc::new(VecModel::from(
        state
            .queue
            .playback_order()
            .map(|i| row(&state.queue.items[i], &state.plugins))
            .collect::<Vec<_>>(),
    )));
    state.update_queue_markers(ui);
}

impl UiState {
    fn update_queue_markers(&self, ui: &AppWindow) {
        let queue = &self.queue;
        let current = queue
            .index
            .filter(|&i| {
                !self.previewing
                    && self
                        .now_playing
                        .as_ref()
                        .is_some_and(|t| t.key == queue.items[i].key)
            })
            .and_then(|i| queue.position_of(i));
        let next = queue
            .next_index(true, |t| playable(t, &self.plugins))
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
                self.queue.items[i].key == item.key && playable(&self.queue.items[i], &self.plugins)
            });
        let index = existing.unwrap_or_else(|| {
            self.queue.push(item);
            self.queue.items.len() - 1
        });
        self.schedule_next(ui, index);
    }

    fn schedule_next(&mut self, ui: &AppWindow, index: usize) {
        let title = self.queue.items[index].title.clone();
        if self.queue.play_next(index) {
            self.protect_heartbeat_next(true);
            refresh_queue(ui, self);
            ui.invoke_notify_row(format!("下一首播放《{title}》").into());
        } else {
            ui.invoke_notify_row("已是当前歌曲".into());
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
            if !s.previewing && s.queue.index == Some(i) {
                s.protect_heartbeat_next(false);
                let _ = player.send(Command::Stop);
                s.play_generation += 1;
                s.loaded = None;
                s.playing = false;
                ui.set_playing(false);
                s.clear_now_playing(&ui);
            }
            s.queue.remove(i);
            if s.heartbeat.is_some() && s.queue.items.iter().all(|t| t.heartbeat_recommendation) {
                s.stop_heartbeat(&ui);
            } else {
                s.request_heartbeat(&jobs);
            }
            refresh_queue(&ui, &s);
            return;
        }
        let item = &s.queue.items[i];
        if !playable(item, &s.plugins) {
            return;
        }
        let kind = match action.as_str() {
            "play-next" => return s.schedule_next(&ui, i),
            "play" => PlayKind::Audio,
            "video" if has_capability(&s.plugins, &item.key.source, "video") => PlayKind::Video,
            _ => return,
        };
        let item = item.clone();
        s.select_queue_track(i);
        play(&ui, &mut s, &jobs, &player, item, kind);
    });
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;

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

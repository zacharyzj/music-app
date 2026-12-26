use super::*;
use rand::seq::SliceRandom;
use std::borrow::Cow;

pub(super) struct Heartbeat {
    playlist: String,
    pending: Option<u64>,
    protect_next: bool,
    failed_tracks: u8,
}

// Stored pages contain favorites only. Every recommendation is inserted
// in memory after restoration and is already available without a page read.
fn recommended(queue: &Queue, index: usize) -> bool {
    !queue.items.is_backed(index) && queue.items.item(index).heartbeat_recommendation
}

impl Heartbeat {
    // Only fill gaps after favorites, never between the current song and an explicit play-next.
    fn slots(&self, queue: &Queue) -> Vec<usize> {
        let Some(position) = queue.position() else {
            return vec![];
        };
        let mut order = queue
            .playback_order()
            .enumerate()
            .skip(position + usize::from(self.protect_next))
            .peekable();
        let mut slots = Vec::new();
        while let Some((position, index)) = order.next() {
            if !recommended(queue, index)
                && order
                    .peek()
                    .is_none_or(|&(_, next)| !recommended(queue, next))
            {
                slots.push(position + 1);
                if slots.len() == 5 {
                    break;
                }
            }
        }
        slots
    }
}

fn keep_favorites(queue: &mut Queue) {
    if !queue
        .items
        .loaded()
        .any(|(_, t)| t.heartbeat_recommendation)
    {
        return;
    }
    if let Some(index) = queue.index
        && recommended(queue, index)
    {
        let previous = queue
            .playback_order()
            .take(queue.position().unwrap_or(0))
            .rfind(|&i| !recommended(queue, i));
        queue.index = previous;
    }
    queue.retain_loaded(|t| !t.heartbeat_recommendation);
}

pub(super) fn playlist_id<'a>(
    source: &str,
    request: &Request,
    marker: &'a Value,
) -> Option<&'a str> {
    let id = marker.as_str().filter(|id| !id.is_empty())?;
    (source == "netease"
        && (request.op == "liked"
            || (request.op == "playlist" && request.args["id"].as_str() == Some(id))))
    .then_some(id)
}

impl UiState {
    pub(super) fn saved_queue(&self) -> Cow<'_, Queue> {
        if self.heartbeat.is_none() {
            return Cow::Borrowed(&self.queue);
        }
        let mut queue = self.queue.clone();
        keep_favorites(&mut queue);
        Cow::Owned(queue)
    }

    pub(super) fn on_heartbeat_page(&self, ui: &AppWindow) -> bool {
        self.heartbeat
            .as_ref()
            .is_some_and(|mix| mix.playlist == ui.get_heartbeat_playlist_id().as_str())
    }

    pub(super) fn change_playback_mode(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
        shuffle_shortcut: bool,
    ) {
        self.resume_heartbeat = None;
        let was_heartbeat = self.stop_heartbeat(ui);
        if shuffle_shortcut {
            if !was_heartbeat || self.queue.playback_mode() != PlaybackMode::Shuffle {
                self.queue.toggle_shuffle();
            }
        } else if !was_heartbeat
            && self.queue.playback_mode() == PlaybackMode::Shuffle
            && self.start_heartbeat(ui, jobs, player, None)
        {
            ui.invoke_notify_row("心动模式 · 喜欢的歌曲中穿插网易云推荐".into());
            return;
        } else {
            self.queue.cycle_playback_mode();
        }
        self.queue.prepare_order(rand::random());
        ui.set_playback_mode(self.queue.playback_mode().into());
        refresh_queue(ui, self);
        ui.invoke_notify_row(ui.get_playback_mode_name());
    }

    pub(super) fn start_heartbeat(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
        selected: Option<&ResourceKey>,
    ) -> bool {
        let playlist = ui.get_heartbeat_playlist_id().to_string();
        if playlist.is_empty()
            || self.page_source != "netease"
            || !has_capability(&self.plugins, "netease", "heartbeat")
        {
            return false;
        }
        let favorites: Vec<_> = self
            .items
            .iter()
            .filter(|t| t.key.source == "netease" && t.kind == "track" && !t.unavailable)
            .cloned()
            .collect();
        // The player bar already identifies the selected song while its stream is resolving.
        let current = self.loaded.as_ref().or_else(|| {
            self.resume
                .as_ref()
                .filter(|_| !self.previewing)
                .map(|p| &p.item.key)
        });
        let seed = selected
            .or(current)
            .and_then(|key| favorites.iter().find(|t| t.key == *key))
            .or_else(|| {
                let current = self.queue.items.get(self.queue.index?)?;
                favorites.iter().find(|t| t.key == current.key)
            })
            .or_else(|| favorites.choose(&mut rand::thread_rng()))
            .cloned();
        let Some(seed) = seed else { return false };
        let index = favorites.iter().position(|t| t.key == seed.key);
        let seed_is_current = current == Some(&seed.key);
        if self.queue.playback_mode() != PlaybackMode::Shuffle {
            self.queue.toggle_shuffle();
        }
        // Entering from shuffle keeps the existing round, including the songs already played.
        if selected.is_none()
            && self.queue.items.len() == favorites.len()
            && self
                .queue
                .items
                .iter()
                .zip(&favorites)
                .all(|(queued, favorite)| queued.key == favorite.key)
        {
            self.queue.index = index;
            self.queue.prepare_order(rand::random());
        } else {
            self.queue.replace(favorites, index, rand::random());
        }
        if !seed_is_current && selected.is_none() {
            self.queue.index = None;
        }
        self.heartbeat = Some(Heartbeat {
            playlist,
            pending: None,
            protect_next: false,
            failed_tracks: 0,
        });
        ui.set_playback_mode(PlayerMode::Heartbeat);
        refresh_queue(ui, self);
        if selected.is_some() {
            play(ui, self, jobs, player, seed, PlayKind::Audio);
        } else if seed_is_current {
            self.request_heartbeat(jobs);
        }
        true
    }

    pub(super) fn stop_heartbeat(&mut self, ui: &AppWindow) -> bool {
        if self.heartbeat.take().is_none() {
            return false;
        }
        keep_favorites(&mut self.queue);
        ui.set_playback_mode(self.queue.playback_mode().into());
        refresh_queue(ui, self);
        true
    }

    pub(super) fn select_queue_track(&mut self, index: usize) {
        self.queue.select_manually(index, rand::random());
        if let Some(mix) = self.heartbeat.as_mut() {
            mix.pending = None;
            mix.failed_tracks = 0;
            let selected = self.queue.items.item(index);
            self.queue
                .retain_loaded(|t| !t.heartbeat_recommendation || t.key == selected.key);
        }
    }

    pub(super) fn protect_heartbeat_next(&mut self, protect: bool) {
        if let Some(mix) = self.heartbeat.as_mut() {
            mix.protect_next = protect;
        }
    }

    pub(super) fn advance_track(&mut self, natural: bool) -> Option<Item> {
        if let Some(mix) = self.heartbeat.as_mut()
            && self
                .queue
                .next_index(natural, |t| playable(t, &self.plugins))
                .is_none()
        {
            // Only favorites participate in the next shuffle round.
            keep_favorites(&mut self.queue);
            mix.pending = None;
        }
        self.advance_available(natural)
    }

    pub(super) fn request_heartbeat(&mut self, jobs: &mpsc::Sender<Job>) {
        let (Some(mix), Some(index)) = (self.heartbeat.as_mut(), self.queue.index) else {
            return;
        };
        let Some(current) = self.queue.items.get(index) else {
            return;
        };
        if mix.pending.is_some() || mix.slots(&self.queue).is_empty() {
            return;
        }
        let position = self.queue.position().unwrap();
        let upcoming: Vec<_> = self
            .queue
            .playback_order()
            .skip(position + 1)
            .filter(|&i| recommended(&self.queue, i))
            .take(3)
            .collect();
        if upcoming.len() > 2 {
            return;
        }
        let recent: Vec<_> = self
            .queue
            .playback_order()
            .take(position + 1)
            .rev()
            .take(40 - upcoming.len())
            .rev()
            .chain(upcoming)
            .map(|i| self.queue.items.item(i).key.id.clone())
            .collect();
        self.heartbeat_generation += 1;
        let generation = self.heartbeat_generation;
        mix.pending = Some(generation);
        let _ = jobs.send(Job {
            source: "netease".into(),
            request: Request::new(
                "heartbeat",
                json!({"playlistId":mix.playlist,"currentId":current.key.id,"recent":recent,"recommendationsOnly":true}),
            ),
            generation,
        });
    }

    pub(super) fn finish_heartbeat(
        &mut self,
        ui: &AppWindow,
        reply: Reply,
        covers: &mpsc::SyncSender<covers::Cover>,
        page_generation: u64,
    ) {
        let Some(mix) = self.heartbeat.as_mut() else {
            return;
        };
        if reply.source != "netease" || mix.pending != Some(reply.generation) {
            return;
        }
        mix.pending = None;
        let batch = reply
            .value
            .and_then(|v| serde_json::from_value::<Page>(v).map_err(|e| e.to_string()));
        let Ok(mut page) = batch else { return };
        let slots = mix.slots(&self.queue);
        if slots.is_empty() {
            return;
        }
        // Older plugins return random favorites as well. The player's shuffle owns their order.
        page.items.retain(|t| {
            t.heartbeat_recommendation
                && t.kind == "track"
                && !t.unavailable
                && !t.key.id.is_empty()
        });
        // Hold only the incoming candidate IDs while checking the queue.
        let mut candidates: HashSet<_> = page.items.iter().map(|t| t.key.id.clone()).collect();
        if candidates.is_empty() {
            return;
        }
        for item in self.queue.items.iter() {
            candidates.remove(&item.key.id);
            if candidates.is_empty() {
                return;
            }
        }
        page.items.retain(|t| candidates.remove(&t.key.id));
        page.items.truncate(slots.len());
        prepare_items(
            &mut page.items,
            &self.plugins,
            "netease",
            covers,
            page_generation,
        );
        for (position, item) in slots.into_iter().zip(page.items).rev() {
            self.queue.insert_shuffled(position, item);
        }
        refresh_queue(ui, self);
    }

    pub(super) fn skip_failed_heartbeat_track(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
        reason: &str,
    ) -> bool {
        let Some(mix) = self.heartbeat.as_mut() else {
            return false;
        };
        mix.failed_tracks += 1;
        if mix.failed_tracks >= 3 {
            self.stop_heartbeat(ui);
            return false;
        }
        ui.invoke_notify_row(format!("{reason} · 心动模式已跳过").into());
        if let Some(next) = self.advance_track(false) {
            play(ui, self, jobs, player, next, PlayKind::Audio);
        }
        true
    }

    pub(super) fn heartbeat_resolved(&mut self) {
        if let Some(mix) = self.heartbeat.as_mut() {
            mix.failed_tracks = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_recommendations_keeps_the_unread_previous_favorite() {
        let items = QueueItems::from_pages([
            QueuePage::deferred(1, || Some(vec![Item::default()])),
            QueuePage::from_items(vec![Item {
                heartbeat_recommendation: true,
                ..Default::default()
            }]),
        ]);
        let mut queue = Queue::default();
        queue.replace(items, Some(1), 0);
        keep_favorites(&mut queue);
        assert_eq!(queue.index, Some(0));
        assert_eq!(queue.items.len(), 1);
        assert!(!queue.items.is_loaded(0));
    }

    #[test]
    fn entry_requires_the_current_users_netease_favorite_playlist() {
        let marker = json!("10");
        for (source, op, id, expected) in [
            ("netease", "liked", "", true),
            ("netease", "playlist", "10", true),
            ("netease", "playlist", "12", false),
            ("netease", "search", "", false),
            ("local", "liked", "", false),
            ("bilibili", "liked", "", false),
        ] {
            assert_eq!(
                playlist_id(source, &Request::new(op, json!({"id":id})), &marker).is_some(),
                expected
            );
        }
        assert!(playlist_id("netease", &Request::new("liked", json!({})), &Value::Null).is_none());
    }

    #[cfg(feature = "ui-smoke")]
    #[test]
    fn switching_while_resolving_and_finishing_a_round_keep_the_favorites() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let plugin = serde_json::from_value(
            json!({"id":"netease","abi":2,"name":"网易云","version":"1.4.1","capabilities":["heartbeat"],"network":[],"media":[]}),
        )?;
        let mut s = UiState::new(Queue::default(), Default::default(), vec![(plugin, true)]);
        s.page_source = "netease".into();
        s.items = ["1", "2"]
            .map(|id| Item {
                key: ResourceKey {
                    source: "netease".into(),
                    id: id.into(),
                },
                kind: "track".into(),
                ..Default::default()
            })
            .to_vec();
        ui.set_heartbeat_playlist_id("10".into());
        let (jobs, requests) = mpsc::channel();
        let (player, _commands) = mpsc::channel();
        let (covers, _covers) = mpsc::sync_channel(2);
        let song = s.items[1].clone();
        s.queue.toggle_shuffle();
        s.replace_queue_from_page(Some(&song.key));
        play(&ui, &mut s, &jobs, &player, song, PlayKind::Audio);
        assert!(s.loaded.is_none());
        s.change_playback_mode(&ui, &jobs, &player, false);
        let request = requests
            .try_iter()
            .find(|j| j.request.op == "heartbeat")
            .unwrap();
        assert_eq!(request.request.args["currentId"], "2");
        assert_eq!(s.advance_track(false).unwrap().key.id, "1");
        s.finish_heartbeat(&ui, Reply {
            source:"netease".into(), op:"heartbeat".into(), args:Value::Null,
            generation:request.generation,
            value:Ok(json!({"items":[{"kind":"track","key":{"source":"netease","id":"9"},"heartbeat_recommendation":true}]})),
        }, &covers, 1);
        assert_eq!(s.queue.position(), Some(1));
        assert_eq!(s.advance_track(true).unwrap().key.id, "9");
        assert_eq!(s.advance_track(true).unwrap().key.id, "2");
        assert_eq!(s.queue.items.len(), 2);
        assert_eq!(s.queue.position(), Some(0));
        assert!(ui.get_heartbeat_active());
        Ok(())
    }

    #[cfg(feature = "ui-smoke")]
    #[test]
    fn mix_refills_without_restarting_the_seed_and_ignores_late_replies() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        ui.show()?;
        let plugin = serde_json::from_value(
            json!({"id":"netease","abi":2,"name":"网易云","version":"1.3.0","capabilities":["heartbeat"],"network":[],"media":[]}),
        )?;
        let mut state = UiState::new(Queue::default(), Default::default(), vec![(plugin, true)]);
        let track = |id: &str| Item {
            key: ResourceKey {
                source: "netease".into(),
                id: id.into(),
            },
            kind: "track".into(),
            title: id.into(),
            ..Default::default()
        };
        state.page_source = "netease".into();
        state.items = vec![track("1"), track("2"), track("3"), track("4")];
        state.queue.replace(state.items.clone(), Some(0), 1);
        state.now_playing = Some(track("1"));
        state.loaded = Some(track("1").key);
        state.playing = true;
        state.queue.toggle_shuffle();
        state.update_rows(&ui);
        ui.window().set_size(slint::PhysicalSize::new(720, 480));
        let clicked = Rc::new(Cell::new(false));
        let observed = clicked.clone();
        ui.on_action(move |action| observed.set(action == "cycle-mode"));
        ui.window().take_snapshot()?;
        crate::test_ui::click(ui.window(), 251., 415.);
        assert!(
            clicked.get(),
            "the compact player bar must dispatch the mode action"
        );
        let (jobs, rx) = mpsc::channel();
        let (player, commands) = mpsc::channel();
        let (covers, _covers) = mpsc::sync_channel(5);
        state.change_playback_mode(&ui, &jobs, &player, false);
        assert_eq!(ui.get_playback_mode(), PlayerMode::Sequential);
        ui.set_heartbeat_playlist_id("10".into());
        for mode in [
            PlayerMode::RepeatAll,
            PlayerMode::RepeatOne,
            PlayerMode::Shuffle,
            PlayerMode::Heartbeat,
        ] {
            state.change_playback_mode(&ui, &jobs, &player, false);
            assert_eq!(ui.get_playback_mode(), mode);
        }
        assert!(ui.get_heartbeat_active() && commands.try_recv().is_err());
        let request = rx.try_recv()?;
        assert_eq!(request.request.args["currentId"], "1");
        assert_eq!(request.request.args["playlistId"], "10");
        assert_eq!(request.request.args["recommendationsOnly"], true);
        assert_eq!(request.request.args["recent"], json!(["1"]));
        assert_eq!(state.queue.playback_mode(), PlaybackMode::Shuffle);
        let ids = |q: &Queue| {
            q.playback_order()
                .map(|i| q.items.item(i).key.id.clone())
                .collect::<Vec<_>>()
        };
        let original = ids(&state.queue);
        assert_eq!(original.len(), 4);
        assert_eq!(original[0], "1");
        assert_eq!(state.saved_queue().playback_mode(), PlaybackMode::Shuffle);
        let result = |generation, value| Reply {
            source: "netease".into(),
            op: "heartbeat".into(),
            args: Value::Null,
            generation,
            value,
        };
        let batch = json!({"items":[
            {"kind":"track","key":{"source":"netease","id":"9"},"heartbeat_recommendation":true},
            {"kind":"track","key":{"source":"netease","id":"2"}},
            {"kind":"track","key":{"source":"netease","id":"9"},"heartbeat_recommendation":true},
            {"kind":"track","key":{"source":"netease","id":"8"},"heartbeat_recommendation":true},
            {"kind":"track","key":{"source":"netease","id":"7"}}
        ]});
        state.finish_heartbeat(
            &ui,
            result(request.generation, Ok(batch.clone())),
            &covers,
            1,
        );
        assert_eq!(
            ids(&state.queue),
            ["1", "9", &original[1], "8", &original[2], &original[3]]
        );
        assert_eq!(ids(&state.saved_queue()), original);
        assert_eq!(ui.get_queue_next(), 1);
        assert!(ui.get_queue().row_data(1).unwrap().recommended);
        assert!(commands.try_recv().is_err());
        state.playback_ended(&ui, &jobs, &player);
        assert_eq!(state.now_playing.as_ref().unwrap().key.id, "9");
        // Saving while a recommendation plays must persist the favorites'
        // cursor and permutation, never the transient recommendation rows.
        let temp = tempfile::tempdir()?;
        let db = Library::open(temp.path())?;
        let mut checkpoint = resume::Checkpoint::default();
        checkpoint.save_changes(&db, &ui, &state)?;
        let (_, restored, _) = resume::Checkpoint::restore(&db)?;
        assert_eq!(restored, *state.saved_queue());
        assert_eq!(ids(&restored), original);
        assert_eq!(ui.get_queue_index(), 1);
        assert_eq!(ui.get_queue_next(), 2);
        let refill = rx.try_iter().find(|j| j.request.op == "heartbeat").unwrap();
        assert_eq!(refill.request.args["recent"], json!(["1", "9", "8"]));
        // The explicit next favorite stays ahead of recommendations from an in-flight refill.
        state.play_next_from_page(&ui, track(&original[3]));
        assert_eq!(ui.get_queue_next(), 2);
        assert_eq!(ids(&state.queue)[2], original[3]);
        state.change_playback_mode(&ui, &jobs, &player, true);
        assert_eq!(ui.get_playback_mode(), PlayerMode::Shuffle);
        assert_eq!(
            ids(&state.queue),
            ["1", &original[3], &original[1], &original[2]]
        );
        assert_eq!(state.queue.position(), Some(0));

        state.loaded = Some(track("1").key);
        state.change_playback_mode(&ui, &jobs, &player, false);
        let pending = rx.try_iter().find(|j| j.request.op == "heartbeat").unwrap();
        assert!(pending.generation > refill.generation);
        assert_eq!(
            ids(&state.queue),
            ["1", &original[3], &original[1], &original[2]]
        );
        state.finish_heartbeat(
            &ui,
            result(refill.generation, Ok(batch.clone())),
            &covers,
            2,
        );
        assert_eq!(state.queue.items.len(), 4);
        state.play_next_from_page(&ui, track("2"));
        state.finish_heartbeat(
            &ui,
            result(pending.generation, Ok(batch.clone())),
            &covers,
            2,
        );
        assert_eq!(&ids(&state.queue)[..3], ["1", "2", "9"]);
        assert_eq!(state.advance_track(true).unwrap().key.id, "2");

        // Picking a recommendation starts a new round with that song first, even off the liked page.
        let recommended = state.queue.playback_order().nth(2).unwrap();
        state.select_queue_track(recommended);
        assert_eq!(state.queue.position(), Some(0));
        assert_eq!(ids(&state.queue)[0], "9");
        assert_eq!(state.queue.items.len(), 5);
        assert_eq!(state.saved_queue().items.len(), 4);
        assert!(state.saved_queue().index.is_none());
        state.change_playback_mode(&ui, &jobs, &player, false);
        assert_eq!(ui.get_playback_mode(), PlayerMode::Sequential);
        assert_eq!(ids(&state.queue), ["1", "2", "3", "4"]);

        // Re-selecting a favorite must discard any outstanding recommendations from the old round.
        state.change_playback_mode(&ui, &jobs, &player, true);
        state.start_heartbeat(&ui, &jobs, &player, Some(&track("1").key));
        let first = rx.try_iter().find(|j| j.request.op == "heartbeat").unwrap();
        state.start_heartbeat(&ui, &jobs, &player, Some(&track("3").key));
        let next = rx.try_iter().find(|j| j.request.op == "heartbeat").unwrap();
        assert_eq!(ids(&state.queue)[0], "3");
        state.finish_heartbeat(&ui, result(first.generation, Ok(batch)), &covers, 2);
        assert_eq!(state.queue.items.len(), 4);
        let order = ids(&state.queue);
        state.finish_heartbeat(
            &ui,
            result(next.generation, Err("网络不可用".into())),
            &covers,
            2,
        );
        assert!(ui.get_heartbeat_active());
        assert_eq!(state.advance_track(false).unwrap().key.id, order[1]);
        assert_eq!(ids(&state.queue), order);
        state.change_playback_mode(&ui, &jobs, &player, true);

        // Selecting a mode must not unpause a song or start a new one.
        let _ = commands.try_iter().count();
        state.playing = false;
        for loaded in [Some(track("1").key), None] {
            state.loaded = loaded;
            state.change_playback_mode(&ui, &jobs, &player, false);
            assert_eq!(ui.get_playback_mode(), PlayerMode::Heartbeat);
            assert!(!state.playing && commands.try_recv().is_err());
            if state.loaded.is_none() {
                assert!(state.advance_track(false).is_some());
            }
            state.change_playback_mode(&ui, &jobs, &player, true);
            assert_eq!(ui.get_playback_mode(), PlayerMode::Shuffle);
        }
        Ok(())
    }
}

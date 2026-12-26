use super::*;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct RemovalKey {
    pub page_source: String,
    pub playlist_id: String,
    pub track: ResourceKey,
}

#[derive(Clone)]
pub(super) struct PendingPlaylistRemove {
    pub page_source: String,
    pub playlist_id: String,
    pub playlist_title: String,
    pub is_favorites: bool,
    pub track: Item,
}

#[derive(Default)]
pub(super) struct PlaylistPageMeta {
    pub editable: bool,
    pub owned: Option<bool>,
    pub fixed: bool,
    pub supports_remove: bool,
}

impl PlaylistPageMeta {
    pub(super) fn from_value(value: &Value) -> Self {
        Self {
            editable: value["playlistEditable"].as_bool().unwrap_or(false),
            owned: value["playlistOwned"].as_bool(),
            fixed: value["playlistFixed"].as_bool().unwrap_or(false),
            supports_remove: value["supportsPlaylistRemove"].as_bool().unwrap_or(false),
        }
    }
}

enum Confirmation {
    Track(Box<PendingPlaylistRemove>),
    LocalPlaylist { id: String, title: String },
}

#[derive(Default)]
pub(super) struct PlaylistRemoveState {
    pub editable: bool,
    pub fixed_favorites: bool,
    confirm: Option<Confirmation>,
    pub inflight: HashMap<RemovalKey, PendingPlaylistRemove>,
    pub pending_favorites: HashMap<favorites::FavoriteKey, (String, String)>,
}

impl UiState {
    pub(super) fn current_playlist_id(&self) -> String {
        if self.last.op == "playlist" {
            self.last.args["id"].as_str().unwrap_or_default().to_owned()
        } else {
            String::new()
        }
    }

    pub(super) fn is_remove_pending(&self, item: &Item) -> bool {
        if item.kind != "track" {
            return false;
        }
        if self.playlist_remove.fixed_favorites {
            return self
                .pending_likes
                .contains(&favorites::FavoriteKey::of(item));
        }
        if self.last.op == "playlist" {
            return self.playlist_remove.inflight.contains_key(&RemovalKey {
                page_source: self.page_source.clone(),
                playlist_id: self.current_playlist_id(),
                track: item.key.clone(),
            });
        }
        false
    }

    pub(super) fn apply_playlist_remove_page(
        &mut self,
        ui: &AppWindow,
        source: &str,
        op: &str,
        meta: &PlaylistPageMeta,
    ) {
        let is_favorites_playlist = op == "liked"
            || (op == "playlist"
                && (meta.fixed
                    || (!ui.get_heartbeat_playlist_id().is_empty()
                        && self.last.args["id"] == ui.get_heartbeat_playlist_id().as_str())));
        let supports_likes = source == "local"
            || self
                .plugins
                .iter()
                .any(|(m, on)| *on && m.id == source && m.supports_likes());
        let can_remove = match (source, op) {
            ("local", "playlist") => true,
            (_, "liked") => supports_likes,
            (_, "playlist") => meta.editable || (is_favorites_playlist && supports_likes),
            _ => false,
        };
        let hint = if can_remove {
            "从歌单删除这首歌"
        } else if op == "playlist" && source != "local" {
            match (meta.owned, meta.supports_remove) {
                (Some(false), _) => "仅支持从自己创建的歌单删除",
                (Some(true), false) => "请更新音乐源插件以支持从歌单删除",
                _ => "当前音乐源暂不支持从歌单删除",
            }
        } else {
            ""
        };
        self.playlist_remove.editable = can_remove;
        self.playlist_remove.fixed_favorites = is_favorites_playlist;
        ui.set_playlist_can_remove(can_remove);
        ui.set_playlist_remove_hint(hint.into());
    }

    pub(super) fn cancel_playlist_remove(&mut self, ui: &AppWindow) {
        self.playlist_remove.confirm = None;
        ui.set_show_remove_confirm(false);
    }

    pub(super) fn clear_playlist_remove_page(&mut self, ui: &AppWindow) {
        self.playlist_remove.editable = false;
        self.playlist_remove.fixed_favorites = false;
        self.cancel_playlist_remove(ui);
        ui.set_playlist_can_remove(false);
        ui.set_playlist_remove_hint("".into());
    }

    pub(super) fn request_playlist_remove(&mut self, ui: &AppWindow, item: Item) {
        if item.kind != "track" || !self.playlist_remove.editable || self.is_remove_pending(&item) {
            return;
        }
        let playlist_title = ui.get_heading().trim().to_owned();
        let playlist_label = if playlist_title.is_empty() {
            "当前歌单"
        } else {
            playlist_title.as_str()
        };
        let is_favorites = self.playlist_remove.fixed_favorites;
        let message = if is_favorites {
            format!("确认把《{}》从「{}」中删除？", item.title, playlist_label)
        } else {
            format!(
                "确认把《{}》从歌单「{}」中删除？",
                item.title, playlist_label
            )
        };
        let notice = if self.page_source == "local" && is_favorites {
            "提醒：删除后会从本地「喜欢的歌曲」中移除，不会删除本地音频文件。".to_owned()
        } else if self.page_source == "local" {
            "提醒：仅从当前本地歌单中删除，不会删除本地音频文件，也不会影响喜欢状态。".to_owned()
        } else if is_favorites {
            format!(
                "提醒：此操作会同时从{}账号的「喜欢的歌曲」删除，并取消喜欢这首歌。",
                self.source_name(&self.page_source)
            )
        } else {
            format!(
                "提醒：此操作会直接从{}歌单中删除这首歌，不会影响「喜欢的歌曲」。",
                self.source_name(&self.page_source)
            )
        };
        let pending = PendingPlaylistRemove {
            page_source: self.page_source.clone(),
            playlist_id: self.current_playlist_id(),
            playlist_title,
            is_favorites,
            track: item,
        };
        self.playlist_remove.confirm = Some(Confirmation::Track(Box::new(pending)));
        ui.set_remove_confirm_title("从歌单删除歌曲".into());
        ui.set_remove_confirm_message(message.into());
        ui.set_remove_confirm_notice(notice.into());
        ui.set_show_remove_confirm(true);
    }

    pub(super) fn request_playlist_delete(&mut self, ui: &AppWindow, id: String, title: String) {
        ui.set_remove_confirm_title("删除本地歌单".into());
        ui.set_remove_confirm_message(format!("确认删除歌单「{title}」？").into());
        ui.set_remove_confirm_notice(
            "删除后无法恢复。音频文件、喜欢的歌曲和其他歌单不受影响。".into(),
        );
        // The list may be refreshed and re-sorted while the dialog is open.
        self.playlist_remove.confirm = Some(Confirmation::LocalPlaylist { id, title });
        ui.set_show_remove_confirm(true);
    }

    pub(super) fn confirm_playlist_remove(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        confirmed: bool,
    ) {
        let pending = self.playlist_remove.confirm.take();
        ui.set_show_remove_confirm(false);
        let pending = match pending.filter(|_| confirmed) {
            Some(Confirmation::Track(track)) => *track,
            Some(Confirmation::LocalPlaylist { id, title }) => {
                send(
                    jobs,
                    generation,
                    "local",
                    "deletePlaylist",
                    json!({"id":id, "name":title}),
                );
                return;
            }
            None => return,
        };
        if pending.is_favorites {
            let fav_key = favorites::FavoriteKey::of(&pending.track);
            if self.set_track_liked(ui, jobs, &pending.track, false) {
                self.playlist_remove
                    .pending_favorites
                    .insert(fav_key, (pending.playlist_title, pending.track.title));
            }
            return;
        }
        let removal_key = RemovalKey {
            page_source: pending.page_source.clone(),
            playlist_id: pending.playlist_id.clone(),
            track: pending.track.key.clone(),
        };
        if self.playlist_remove.inflight.contains_key(&removal_key) {
            return;
        }
        self.playlist_remove
            .inflight
            .insert(removal_key, pending.clone());
        self.refresh_remove_states(ui);
        if pending.page_source == "local" {
            send(
                jobs,
                generation,
                "local",
                "removeFromPlaylist",
                json!({
                    "id": pending.playlist_id,
                    "track": pending.track.key.id,
                    "source": pending.track.key.source,
                }),
            );
        } else {
            send(
                jobs,
                generation,
                &pending.page_source,
                "removeFromPlaylist",
                json!({
                    "id": pending.playlist_id,
                    "trackIds": [pending.track.key.id],
                }),
            );
        }
    }

    pub(super) fn refresh_remove_states(&self, ui: &AppWindow) {
        let rows = ui.get_rows();
        for (i, item) in self.items.iter().enumerate() {
            if item.kind != "track" {
                continue;
            }
            let pending = self.is_remove_pending(item);
            if let Some(mut row) = rows.row_data(i)
                && row.remove_pending != pending
            {
                row.remove_pending = pending;
                rows.set_row_data(i, row);
            }
        }
    }

    pub(super) fn finish_remove_from_playlist(&mut self, ui: &AppWindow, reply: Reply) {
        let playlist_id = reply.args["id"].as_str().unwrap_or_default();
        let track_key = if reply.source == "local" {
            ResourceKey {
                source: reply.args["source"].as_str().unwrap_or("local").to_owned(),
                id: reply.args["track"].as_str().unwrap_or_default().to_owned(),
            }
        } else {
            ResourceKey {
                source: reply.source.clone(),
                id: reply.args["trackIds"]
                    .as_array()
                    .and_then(|list| list.first())
                    .and_then(Value::as_str)
                    .or_else(|| reply.args["track"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
            }
        };
        let pending = self.playlist_remove.inflight.remove(&RemovalKey {
            page_source: reply.source.clone(),
            playlist_id: playlist_id.to_owned(),
            track: track_key.clone(),
        });
        let title = pending
            .as_ref()
            .map(|p| format!("《{}》", p.track.title))
            .or_else(|| {
                self.items
                    .iter()
                    .find(|item| item.key == track_key)
                    .map(|item| format!("《{}》", item.title))
            })
            .unwrap_or_else(|| "这首歌".into());
        let name = pending
            .as_ref()
            .filter(|p| !p.playlist_title.trim().is_empty())
            .map(|p| format!("歌单「{}」", p.playlist_title.trim()))
            .or_else(|| {
                (reply.source == "local").then(|| {
                    self.playlists
                        .iter()
                        .find(|p| p.key.id == playlist_id)
                        .map(|p| format!("歌单「{}」", p.title))
                })?
            })
            .unwrap_or_else(|| "歌单".into());
        let message = match reply.value {
            Err(e) => format!("从{name}删除{title}失败 · {e}"),
            Ok(_) => {
                if self.page_source == reply.source
                    && self.last.op == "playlist"
                    && self.last.args["id"].as_str() == Some(playlist_id)
                {
                    self.remove_visible_track(ui, &track_key);
                }
                format!("已从{name}删除{title}")
            }
        };
        self.refresh_remove_states(ui);
        ui.invoke_notify_row(message.into());
    }
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;

    fn netease_manifest() -> Manifest {
        serde_json::from_value(json!({
            "id": "netease",
            "name": "网易云音乐",
            "version": "1.4.3",
            "abi": 2,
            "capabilities": ["download", "heartbeat"],
            "network": [],
            "media": []
        }))
        .unwrap()
    }

    fn track(source: &str, id: &str, title: &str) -> Item {
        Item {
            key: ResourceKey {
                source: source.into(),
                id: id.into(),
            },
            kind: "track".into(),
            title: title.into(),
            ..Default::default()
        }
    }

    fn reply(job: Job, value: std::result::Result<Value, String>) -> Reply {
        Reply {
            source: job.source,
            op: job.request.op,
            args: job.request.args,
            generation: job.generation,
            value,
        }
    }

    #[test]
    fn remote_playlist_remove_requires_confirmation_keeps_like_and_handles_failures() -> Result<()>
    {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut s = UiState::new(
            Queue::default(),
            Default::default(),
            vec![(netease_manifest(), true)],
        );
        let first = track("netease", "42", "不得不爱");
        let second = track("netease", "43", "Seve");
        let fav = favorites::FavoriteKey::of(&second);
        s.page_source = "netease".into();
        s.last = Request::new("playlist", json!({"id": "88"}));
        s.likes.insert(fav.clone(), true);
        s.items = vec![first, second.clone()];
        ui.set_heading("我的歌单".into());
        ui.set_remote_playlist(true);
        s.apply_playlist_remove_page(
            &ui,
            "netease",
            "playlist",
            &PlaylistPageMeta::from_value(&json!({
                "playlistEditable": true,
                "playlistOwned": true,
                "supportsPlaylistRemove": true
            })),
        );
        s.update_rows(&ui);
        assert!(ui.get_playlist_can_remove());
        assert_eq!(ui.get_playlist_remove_hint(), "从歌单删除这首歌");

        let (jobs, rx) = mpsc::channel();
        let generation = AtomicU64::new(5);

        s.request_playlist_remove(&ui, second.clone());
        assert!(ui.get_show_remove_confirm());
        assert_eq!(ui.get_remove_confirm_title(), "从歌单删除歌曲");
        assert!(ui.get_remove_confirm_message().contains("《Seve》"));
        assert!(ui.get_remove_confirm_message().contains("我的歌单"));
        assert!(ui.get_remove_confirm_notice().contains("网易云音乐"));
        assert!(ui.get_remove_confirm_notice().contains("不会影响"));

        // Cancelling keeps the track untouched and dispatches nothing.
        s.confirm_playlist_remove(&ui, &jobs, &generation, false);
        assert!(!ui.get_show_remove_confirm());
        assert!(rx.try_recv().is_err());
        assert_eq!(ui.get_rows().row_count(), 2);

        // Confirming marks row pending, ignores duplicate requests, and recovers on failure.
        s.request_playlist_remove(&ui, second.clone());
        s.confirm_playlist_remove(&ui, &jobs, &generation, true);
        assert!(!ui.get_show_remove_confirm());
        assert!(ui.get_rows().row_data(1).unwrap().remove_pending);
        s.request_playlist_remove(&ui, second.clone());
        assert!(!ui.get_show_remove_confirm());
        let failed = rx.try_recv()?;
        assert_eq!(failed.source, "netease");
        assert_eq!(failed.request.op, "removeFromPlaylist");
        assert_eq!(failed.request.args, json!({"id": "88", "trackIds": ["43"]}));
        s.finish_remove_from_playlist(&ui, reply(failed, Err("网络超时".into())));
        assert!(!ui.get_rows().row_data(1).unwrap().remove_pending);
        assert_eq!(ui.get_rows().row_count(), 2);

        // Retry and succeed: row disappears, status updates, and liked state stays true.
        s.request_playlist_remove(&ui, second);
        s.confirm_playlist_remove(&ui, &jobs, &generation, true);
        let ok = rx.try_recv()?;
        s.finish_remove_from_playlist(&ui, reply(ok, Ok(json!(true))));
        assert_eq!(s.items.len(), 1);
        assert_eq!(ui.get_rows().row_count(), 1);
        assert_eq!(ui.get_status(), "1 项");
        assert!(s.is_liked(&fav));
        Ok(())
    }

    #[test]
    fn non_editable_and_favorites_playlists_set_expected_hints_and_paths() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut s = UiState::new(
            Queue::default(),
            Default::default(),
            vec![(netease_manifest(), true)],
        );
        let song = track("netease", "99", "喜欢曲目");
        s.page_source = "netease".into();
        s.last = Request::new("playlist", json!({"id": "77"}));
        s.items = vec![song.clone()];

        // Foreign playlist cannot be edited.
        s.apply_playlist_remove_page(
            &ui,
            "netease",
            "playlist",
            &PlaylistPageMeta::from_value(&json!({
                "playlistEditable": false,
                "playlistOwned": false,
                "supportsPlaylistRemove": true
            })),
        );
        assert!(!ui.get_playlist_can_remove());
        assert_eq!(ui.get_playlist_remove_hint(), "仅支持从自己创建的歌单删除");
        s.request_playlist_remove(&ui, song.clone());
        assert!(!ui.get_show_remove_confirm());

        // Older plugin without removeFromPlaylist shows upgrade hint for owned custom playlist.
        s.apply_playlist_remove_page(
            &ui,
            "netease",
            "playlist",
            &PlaylistPageMeta::from_value(&json!({
                "playlistEditable": false,
                "playlistOwned": true,
                "supportsPlaylistRemove": false
            })),
        );
        assert!(!ui.get_playlist_can_remove());
        assert_eq!(
            ui.get_playlist_remove_hint(),
            "请更新音乐源插件以支持从歌单删除"
        );

        // Fixed favorites playlist (even on older plugin) confirms and routes through unlike.
        ui.set_heading("我喜欢的音乐".into());
        s.likes.insert(favorites::FavoriteKey::of(&song), true);
        s.apply_playlist_remove_page(
            &ui,
            "netease",
            "playlist",
            &PlaylistPageMeta::from_value(&json!({
                "playlistEditable": false,
                "playlistOwned": true,
                "playlistFixed": true,
                "supportsPlaylistRemove": false
            })),
        );
        s.update_rows(&ui);
        assert!(ui.get_playlist_can_remove());
        let (jobs, rx) = mpsc::channel();
        let generation = AtomicU64::new(2);
        s.request_playlist_remove(&ui, song.clone());
        assert!(ui.get_show_remove_confirm());
        assert!(ui.get_remove_confirm_notice().contains("取消喜欢"));
        s.confirm_playlist_remove(&ui, &jobs, &generation, true);
        assert!(ui.get_rows().row_data(0).unwrap().remove_pending);
        let unlike = rx.try_recv()?;
        assert_eq!(unlike.request.op, "like");
        assert_eq!(unlike.request.args, json!({"id": "99", "on": false}));
        s.finish_like(&ui, reply(unlike, Ok(Value::Null)), &jobs, &generation);
        assert!(s.items.is_empty());
        assert_eq!(ui.get_rows().row_count(), 0);
        assert!(!s.is_liked(&favorites::FavoriteKey::of(&song)));
        Ok(())
    }

    #[test]
    fn local_custom_playlist_remove_confirms_and_updates_library() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let dir = tempfile::tempdir()?;
        let mut db = Library::open(dir.path())?;
        let song = track("netease", "50", "本地副本曲");
        let (playlist_id, _) = db.import_playlist(None, "收藏歌单", std::slice::from_ref(&song))?;
        let mut s = UiState::new(
            Queue::default(),
            Default::default(),
            vec![(netease_manifest(), true)],
        );
        s.page_source = "local".into();
        s.last = Request::new("playlist", json!({"id": playlist_id}));
        ui.set_heading("收藏歌单".into());
        ui.set_local_playlist_kind(LocalPlaylistKind::Custom);
        s.apply_playlist_remove_page(&ui, "local", "playlist", &PlaylistPageMeta::default());
        s.local_playlist.tracks = vec![song.clone()];
        s.refresh_local_playlist(&ui);
        let (jobs, rx) = mpsc::channel();
        let generation = AtomicU64::new(1);

        s.request_playlist_remove(&ui, song);
        assert!(ui.get_show_remove_confirm());
        assert!(
            ui.get_remove_confirm_notice()
                .contains("不会删除本地音频文件")
        );
        s.confirm_playlist_remove(&ui, &jobs, &generation, true);
        let job = rx.try_recv()?;
        assert_eq!(
            (job.source.as_str(), job.request.op.as_str()),
            ("local", "removeFromPlaylist")
        );
        let result = db.call(job.request.clone())?;
        s.finish_remove_from_playlist(&ui, reply(job, Ok(result)));
        assert!(s.items.is_empty());
        assert!(s.local_playlist.tracks.is_empty());
        assert_eq!(
            db.call(Request::new("playlist", json!({"id": playlist_id})))?["items"],
            json!([])
        );
        Ok(())
    }
}

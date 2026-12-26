mod rows;

use super::*;

pub(super) fn is_page(op: &str) -> bool {
    matches!(
        op,
        "library"
            | "home"
            | "browse"
            | "search"
            | "album"
            | "artist"
            | "playlist"
            | "playlists"
            | "liked"
            | "recent"
            | "savedAlbums"
    )
}

impl UiState {
    pub(super) fn clear_page(&mut self, ui: &AppWindow) {
        self.video_menu.close(ui);
        self.resume_heartbeat = None;
        self.items.clear();
        self.clear_suggestions(ui);
        ui.set_page_error("".into());
        ui.set_playlist_overview(false);
        self.local_playlist = Default::default();
        ui.set_playlist_query("".into());
        ui.set_playlist_filter_index(0);
        let current = self.now_playing.as_ref().map(favorites::FavoriteKey::of);
        self.likes
            .retain(|key, _| current.as_ref() == Some(key) || self.pending_likes.contains(key));
        self.next_offset = 0;
        self.page_source = self.source.clone();
        self.online = None;
        ui.set_can_filter(false);
        self.page_links.clear();
        ui.set_online_sources(ModelRc::default());
        ui.set_page_links(ModelRc::default());
        ui.set_page_tabs(ModelRc::default());
        ui.set_rows(ModelRc::default());
        ui.set_card_groups(ModelRc::default());
        ui.set_cards(false);
        ui.set_heartbeat_playlist_id("".into());
        ui.set_page_has_video(false);
        ui.set_more(false);
        ui.set_next_label("加载更多".into());
        ui.set_search_page(false);
        ui.set_can_download(false);
        ui.set_home_page(false);
        ui.set_album_detail(false);
        ui.set_local_playlist_kind(LocalPlaylistKind::None);
        ui.set_remote_playlist(false);
        self.clear_playlist_remove_page(ui);
        ui.set_has_error(false);
    }

    pub(super) fn reload_page(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
    ) {
        // An invalidated "more" request must not replay the last accepted offset.
        if let Some(args) = self.last.args.as_object_mut() {
            args.remove("offset");
        }
        self.next_offset = 0;
        ui.set_busy(true);
        ui.set_has_error(false);
        ui.set_page_error("".into());
        send(
            jobs,
            generation,
            &self.page_source,
            &self.last.op,
            self.last.args.clone(),
        );
    }

    pub(super) fn accept_page(&self, source: &str, op: &str, page: &mut Page) -> bool {
        if source != self.page_source || self.last.op != op || self.online.is_some() {
            return false;
        }
        let last = self.last.args["offset"].as_u64().unwrap_or(0);
        if op != "browse" || self.next_offset != last {
            return page.offset == 0 || page.offset != last;
        }
        // A card action can move the cursor back to the last page. Ignore an in-flight
        // "more" reply until that page has been refilled, without cancelling cover loads.
        if page.offset != last {
            return false;
        }
        if last > 0 {
            let visible: HashSet<_> = self.items.iter().map(|item| &item.key).collect();
            page.items.retain(|item| !visible.contains(&item.key));
        }
        true
    }

    pub(super) fn finish_page(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        player: &mpsc::Sender<Command>,
        covers: &mpsc::SyncSender<covers::Cover>,
        reply: Reply,
    ) {
        if reply.source != self.page_source || reply.op != self.last.op || self.online.is_some() {
            return;
        }
        let v = match reply.value {
            Ok(v) => v,
            Err(error) => {
                page_error(ui, &error);
                return;
            }
        };
        let mut links: Vec<Navigation> =
            serde_json::from_value(v["links"].clone()).unwrap_or_default();
        links.retain(|n| n.op == "browse");
        let tabs: Vec<Navigation> = serde_json::from_value(v["tabs"].clone()).unwrap_or_default();
        let heartbeat_id = v["heartbeatPlaylistId"].clone();
        let playlist_meta = playlist_remove::PlaylistPageMeta::from_value(&v);

        let mut page = match serde_json::from_value::<Page>(v) {
            Ok(page) => page,
            Err(error) => {
                page_error(ui, &format!("无法读取列表 · {error}"));
                return;
            }
        };
        if !self.accept_page(&reply.source, &reply.op, &mut page) {
            return;
        }
        ui.set_busy(false);
        ui.set_page_error("".into());
        ui.set_playlist_overview(reply.source == "local" && reply.op == "playlists");
        self.last = Request::new(&reply.op, reply.args);
        ui.set_heartbeat_playlist_id(
            if has_capability(&self.plugins, &reply.source, "heartbeat") {
                heartbeat::playlist_id(&reply.source, &self.last, &heartbeat_id)
                    .unwrap_or_default()
                    .into()
            } else {
                "".into()
            },
        );
        let local_miss = reply.source == "local"
            && reply.op == "search"
            && page.offset == 0
            && page.items.is_empty()
            && self.last.args["query"]
                .as_str()
                .is_some_and(|q| !q.trim().is_empty());
        if local_miss && self.begin_online(ui, jobs, generation) {
            return;
        }
        ui.set_search_page(reply.op == "search");
        ui.set_can_download(has_capability(&self.plugins, &reply.source, "download"));
        ui.set_page_account_actions(
            self.plugins
                .iter()
                .find(|(m, _)| m.id == reply.source)
                .is_none_or(|(m, _)| m.supports_likes()),
        );
        if ui.get_video_feed() && reply.op == "browse" {
            self.page_tabs = tabs.into_iter().filter(|n| n.op == "browse").collect();
        }
        show_page_navigation(ui, self, links);
        ui.set_album_detail(reply.op == "album" && reply.source != "local");
        ui.set_home_page(reply.op == "home");
        ui.set_local_playlist_kind(match (reply.source.as_str(), reply.op.as_str()) {
            ("local", "playlist") => LocalPlaylistKind::Custom,
            ("local", "liked") => LocalPlaylistKind::Favorites,
            _ => LocalPlaylistKind::None,
        });
        ui.set_remote_playlist(reply.op == "playlist" && reply.source != "local");
        self.apply_playlist_remove_page(ui, &reply.source, &reply.op, &playlist_meta);
        let start = self.items.len();
        let append_local = reply.source == "local"
            && page.offset > 0
            && page.offset == start as u64
            && !ui.get_local_playlist();
        let cards = if append_local {
            ui.get_cards()
        } else {
            !page.items.is_empty()
        };
        ui.set_cards(cards && page.items.iter().all(|i| i.kind != "track"));
        prepare_items(
            &mut page.items,
            &self.plugins,
            &reply.source,
            covers,
            reply.generation,
        );
        ui.set_heading(if reply.source == "local" && reply.op == "search" {
            "本地搜索结果".into()
        } else {
            page.title.into()
        });
        if reply.op == "liked" {
            self.likes.extend(
                page.items
                    .iter()
                    .filter(|t| t.kind == "track")
                    .map(|t| (favorites::FavoriteKey::of(t), true)),
            );
            ui.set_current_favorite(self.current_favorite());
        } else {
            self.request_likes(jobs, generation, &page.items);
        }
        self.next_offset = page.offset.saturating_add(if reply.source == "local" {
            music_library::PAGE_SIZE as u64
        } else {
            50
        });
        ui.set_has_error(false);
        ui.set_more(page.more);
        if ui.get_local_playlist() {
            self.local_playlist.tracks = page.items;
            self.refresh_local_playlist(ui);
            return;
        }
        if page.offset > 0 {
            self.items.extend(page.items);
        } else {
            self.items = page.items;
        }
        if append_local {
            self.append_local_rows(ui, start);
        } else {
            self.update_rows(ui);
        }
        if let Some(id) = self.resume_heartbeat.take()
            && id == ui.get_heartbeat_playlist_id().as_str()
        {
            self.start_heartbeat(ui, jobs, player, None);
        }
        let status = if local_miss {
            "本地未找到匹配内容，可在设置中安装并启用在线音乐源".to_owned()
        } else {
            format!("{} 项", self.items.len())
        };
        ui.set_status(status.into());
    }
}

fn page_error(ui: &AppWindow, error: &str) {
    ui.set_busy(false);
    ui.set_has_error(true);
    ui.set_page_error(error.into());
    ui.set_status(error.into());
}

pub(super) fn show_page_navigation(ui: &AppWindow, state: &mut UiState, links: Vec<Navigation>) {
    if state.last.op == "home" {
        let title = state
            .nav
            .iter()
            .find(|n| n.op == "home")
            .map(|n| n.title.clone())
            .unwrap_or_else(|| "首页".into());
        state.page_tabs = vec![Navigation {
            title,
            op: "home".into(),
            args: json!({}),
        }];
        state.page_tabs.extend(links.iter().cloned());
    }
    let mut args = state.last.args.clone();
    if let Some(args) = args.as_object_mut() {
        args.remove("offset");
    }
    let active = state
        .page_tabs
        .iter()
        .position(|tab| tab.op == state.last.op && tab.args == args)
        .or_else(|| {
            // Keep the same view selected when a plugin's :0 page advances.
            if state.last.op != "browse" {
                return None;
            }
            let (current, offset) = args["page"].as_str()?.rsplit_once(':')?;
            if offset.is_empty() || !offset.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            state.page_tabs.iter().position(|tab| {
                tab.op == "browse"
                    && tab.args["page"].as_str().and_then(|p| p.strip_suffix(":0")) == Some(current)
            })
        });
    ui.set_page_tab_index(active.map_or(-1, |i| i as i32));
    ui.set_page_tabs(
        if active.is_some() && (!ui.get_video_feed() || state.page_tabs.len() > 1) {
            ModelRc::new(VecModel::from(
                state
                    .page_tabs
                    .iter()
                    .map(|n| Nav {
                        title: n.title.clone().into(),
                    })
                    .collect::<Vec<_>>(),
            ))
        } else {
            ModelRc::default()
        },
    );
    state.page_links = links
        .into_iter()
        .filter(|n| {
            active.is_none()
                || !state
                    .page_tabs
                    .iter()
                    .any(|t| t.op == n.op && t.args == n.args)
        })
        .collect();
    ui.set_page_links(ModelRc::new(VecModel::from(
        state
            .page_links
            .iter()
            .map(|n| Nav {
                title: n.title.clone().into(),
            })
            .collect::<Vec<_>>(),
    )));
}

#[cfg(all(test, feature = "ui-smoke"))]
#[test]
fn page_results_are_isolated_from_edits_and_playback() -> Result<()> {
    let _clock = test_ui::test_clock()?;
    let ui = AppWindow::new()?;
    let mut state = UiState::new(Queue::default(), Default::default(), vec![]);
    let (jobs, rx) = mpsc::channel();
    let (player, _commands) = mpsc::channel();
    let (covers, _images) = mpsc::sync_channel(4);
    let generation = AtomicU64::new(2);
    let reply = |op: &str, generation, value| Reply {
        source: "local".into(),
        op: op.into(),
        generation,
        args: json!({}),
        value,
    };
    state.play_generation = 1;
    for op in ["saveAlbum", "persist-downloads", "lyrics", "resolve"] {
        assert!(state.accepts_reply(&reply(op, 1, Ok(Value::Null)), 2));
    }
    assert!(!state.accepts_reply(&reply("search", 1, Ok(Value::Null)), 2));
    assert!(!state.accepts_reply(&reply("resolve", 2, Ok(Value::Null)), 2));
    ui.set_busy(true);
    ui.set_resolving(true);
    let mut finish = |result| state.finish_page(&ui, &jobs, &generation, &player, &covers, result);
    finish(reply("playlists", 2, Ok(json!(Page::default()))));
    assert!(ui.get_busy());
    assert!(!ui.get_playlist_overview());
    finish(reply("library", 2, Err("无法加载".into())));
    assert!(!ui.get_busy());
    assert_eq!(ui.get_page_error(), "无法加载");
    finish(reply("library", 2, Ok(json!(Page::default()))));
    assert!(ui.get_resolving());
    assert!(ui.get_page_error().is_empty());
    assert!(!ui.get_has_error());

    state.last = Request::new("browse", json!({"page":"feed","offset":50}));
    state.next_offset = 100;
    state.reload_page(&ui, &jobs, &generation);
    let refresh = rx.try_recv()?;
    assert!(ui.get_busy());
    assert_eq!(refresh.request.args, json!({"page":"feed"}));
    assert_eq!(state.next_offset, 0);
    Ok(())
}

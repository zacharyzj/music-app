use super::*;

enum Draft {
    Create,
    Add(Box<Item>),
    Rename { id: String, name: String },
}

impl Draft {
    fn open(self, ui: &AppWindow, pending: &RefCell<Option<Draft>>) {
        let (title, submit, initial) = match &self {
            Self::Create => ("创建本地歌单", "创建", ""),
            Self::Add(_) => ("创建新歌单并加入", "创建并加入", ""),
            Self::Rename { name, .. } => ("重命名歌单", "保存", name.as_str()),
        };
        ui.set_playlist_editor_title(title.into());
        ui.set_playlist_editor_submit(submit.into());
        ui.set_playlist_editor_name(initial.into());
        *pending.borrow_mut() = Some(self);
        ui.set_show_playlist_editor(true);
    }

    fn submit(self, name: &str, jobs: &mpsc::Sender<Job>, generation: &AtomicU64) {
        let mut args = match self {
            Self::Create => json!({}),
            Self::Add(track) => track_args(&track),
            Self::Rename { id, .. } => {
                send(
                    jobs,
                    generation,
                    "local",
                    "renamePlaylist",
                    json!({"id":id, "name":name}),
                );
                return;
            }
        };
        args["name"] = json!(name);
        send(jobs, generation, "local", "createPlaylist", args);
    }
}

pub(crate) fn install(
    ui: &AppWindow,
    state: Rc<RefCell<UiState>>,
    jobs: mpsc::Sender<Job>,
    generation: Arc<AtomicU64>,
) {
    let draft = Rc::new(RefCell::new(None));
    let pending = draft.clone();
    let weak = ui.as_weak();
    let st = state.clone();
    ui.on_manage_playlist(move |action| {
        let Some(ui) = weak.upgrade() else { return };
        if action == PlaylistAction::Create {
            Draft::Create.open(&ui, &pending);
            return;
        }
        let mut s = st.borrow_mut();
        let Some(playlist) = ui
            .get_playlist_index()
            .checked_sub(1)
            .and_then(|i| s.playlists.get(i as usize))
        else {
            return;
        };
        let id = playlist.key.id.clone();
        let name = playlist.title.clone();
        if action == PlaylistAction::Delete {
            s.request_playlist_delete(&ui, id, name);
        } else {
            Draft::Rename { id, name }.open(&ui, &pending);
        }
    });
    let pending = draft.clone();
    let weak = ui.as_weak();
    let st = state.clone();
    ui.on_row_playlist_create(move |row| {
        if let Some(ui) = weak.upgrade()
            && let Some(item) = st
                .borrow()
                .items
                .get(row as usize)
                .filter(|i| i.kind == "track")
        {
            Draft::Add(Box::new(item.clone())).open(&ui, &pending);
        }
    });
    let pending = draft.clone();
    ui.on_cancel_playlist_edit(move || {
        pending.borrow_mut().take();
    });
    let job = jobs.clone();
    let genr = generation.clone();
    ui.on_submit_playlist_name(move |name| {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(edit) = draft.borrow_mut().take() else {
            return false;
        };
        edit.submit(name, &job, &genr);
        true
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = jobs.clone();
    let genr = generation.clone();
    ui.on_confirm_playlist_remove(move |confirmed| {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut()
                .confirm_playlist_remove(&ui, &job, &genr, confirmed);
        }
    });
    let job = jobs.clone();
    let genr = generation.clone();
    ui.on_row_playlist_add(move |row, playlist| {
        let s = state.borrow();
        if let Some(item) = s
            .items
            .get(row as usize)
            .filter(|item| item.kind == "track")
            && let Some(target) = s.playlists.get(playlist as usize)
        {
            add_track(&job, &genr, target, item);
        }
    });
    ui.on_open_playlist_folder(move || {
        send(&jobs, &generation, "local", "openPlaylistFolder", json!({}))
    });
}

impl UiState {
    fn set_playlist_choices(&mut self, ui: &AppWindow, items: Vec<Item>) {
        let selected = ui
            .get_playlist_index()
            .checked_sub(1)
            .and_then(|i| self.playlists.get(i as usize))
            .and_then(|old| items.iter().position(|p| p.key == old.key));
        self.playlists = items;
        ui.set_playlist_names(playlist_import::labels(
            std::iter::once("加入播放队列".to_owned())
                .chain(self.playlists.iter().map(|p| p.title.clone())),
        ));
        ui.set_playlist_index(selected.map_or(0, |i| i as i32 + 1));
    }

    pub(crate) fn finish_playlist_edit(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        reply: Reply,
    ) {
        if reply.op == "addToPlaylist" {
            self.finish_add_track(ui, reply);
            return;
        }
        if reply.op == "local-playlists" {
            match reply
                .value
                .and_then(|v| serde_json::from_value::<Page>(v).map_err(|e| e.to_string()))
            {
                Ok(page) => self.set_playlist_choices(ui, page.items),
                Err(e) => ui.invoke_notify_row(format!("读取本地歌单失败 · {e}").into()),
            }
            return;
        }
        if let Err(e) = reply.value {
            ui.invoke_notify_row(format!("歌单操作失败 · {e}").into());
            return;
        }
        let name = reply.args["name"].as_str().unwrap_or_default();
        let message = match reply.op.as_str() {
            "renamePlaylist" => format!("歌单已重命名为「{name}」"),
            "deletePlaylist" => format!("已删除歌单「{name}」"),
            _ => match reply.args["title"].as_str() {
                Some(title) => format!("《{title}》已加入新歌单「{name}」"),
                None => format!("已创建歌单「{name}」"),
            },
        };
        ui.invoke_notify_row(message.into());
        send(jobs, generation, "local", "local-playlists", json!({}));
        if self.page_source != "local" || self.online.is_some() {
            return;
        }
        if self.last.op == "playlists"
            || (self.last.op == "search" && self.last.args["kind"] == "playlist")
        {
            let mut args = self.last.args.clone();
            args["offset"] = json!(0);
            send(jobs, generation, "local", &self.last.op, args);
        } else if self.last.op == "playlist" && self.last.args["id"] == reply.args["id"] {
            if reply.op == "renamePlaylist" {
                ui.set_heading(name.into());
            } else if reply.op == "deletePlaylist"
                && let Some(index) = self.nav.iter().position(|n| n.op == "playlists")
            {
                let settings = ui.get_show_settings();
                self.navigate(ui, jobs, generation, index as i32);
                ui.set_show_settings(settings);
            }
        }
    }

    fn finish_add_track(&self, ui: &AppWindow, reply: Reply) {
        let title = reply.args["title"]
            .as_str()
            .map(|title| format!("《{title}》"))
            .unwrap_or_else(|| "这首歌".into());
        let message = match reply.value {
            Err(e) => format!("{title}操作失败 · {e}"),
            Ok(changed) => {
                let name = self
                    .playlists
                    .iter()
                    .find(|p| p.key.id == reply.args["id"].as_str().unwrap_or_default())
                    .map(|p| format!("歌单「{}」", p.title))
                    .unwrap_or_else(|| "歌单".into());
                if changed == false {
                    format!("{title}已在{name}中")
                } else {
                    format!("{title}已加入{name}")
                }
            }
        };
        ui.invoke_notify_row(message.into());
    }
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;

    fn playlist(id: &str) -> Item {
        Item {
            key: ResourceKey {
                source: "local".into(),
                id: id.into(),
            },
            title: id.into(),
            kind: "playlist".into(),
            ..Default::default()
        }
    }

    #[test]
    fn edit_and_confirmation_keep_the_original_target_when_choices_change() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let state = Rc::new(RefCell::new(UiState::new(
            Queue::default(),
            Default::default(),
            vec![],
        )));
        let (jobs, rx) = mpsc::channel();
        install(&ui, state.clone(), jobs, Arc::new(AtomicU64::new(1)));
        let choices = |a, b| {
            state
                .borrow_mut()
                .set_playlist_choices(&ui, vec![playlist(a), playlist(b)])
        };
        choices("A", "B");
        ui.invoke_manage_playlist(PlaylistAction::Delete);
        assert!(!ui.get_show_remove_confirm());
        ui.set_playlist_index(1);
        ui.invoke_manage_playlist(PlaylistAction::Rename);
        assert_eq!(ui.get_playlist_editor_name(), "A");
        choices("B", "A");
        assert_eq!(ui.get_playlist_index(), 2);
        assert!(!ui.invoke_submit_playlist_name("   ".into()));
        assert!(ui.invoke_submit_playlist_name("  C ".into()));
        let edit = rx.try_recv()?.request;
        assert_eq!(edit.op, "renamePlaylist");
        assert_eq!(edit.args, json!({"id":"A","name":"C"}));
        ui.set_show_playlist_editor(false);
        ui.invoke_manage_playlist(PlaylistAction::Delete);
        assert!(ui.get_show_remove_confirm());
        assert!(ui.get_remove_confirm_message().contains("「A」"));
        ui.invoke_confirm_playlist_remove(false);
        assert!(rx.try_recv().is_err());
        ui.invoke_manage_playlist(PlaylistAction::Delete);
        ui.set_playlist_index(1);
        ui.invoke_confirm_playlist_remove(true);
        ui.invoke_confirm_playlist_remove(true);
        let delete = rx.try_recv()?.request;
        assert_eq!(delete.op, "deletePlaylist");
        assert_eq!(delete.args["id"], "A");
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn late_edits_refresh_only_the_affected_local_page() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut state = UiState::new(Queue::default(), Default::default(), vec![]);
        let (jobs, rx) = mpsc::channel();
        let generation = AtomicU64::new(6);
        let edit = |op: &str| Reply {
            source: "local".into(),
            op: op.into(),
            generation: 1,
            args: json!({"name":"A","id":"1"}),
            value: Ok(Value::Null),
        };
        let refresh = |state: &mut UiState, op| {
            state.finish_playlist_edit(&ui, &jobs, &generation, edit(op));
            rx.try_iter().map(|job| job.request.op).collect::<Vec<_>>()
        };
        assert_eq!(refresh(&mut state, "createPlaylist"), ["local-playlists"]);
        assert_eq!(state.last.op, "library");
        state.last = Request::new("search", json!({"kind":"playlist","query":"A"}));
        assert_eq!(
            refresh(&mut state, "createPlaylist"),
            ["local-playlists", "search"]
        );
        state.online = Some(Default::default());
        assert_eq!(refresh(&mut state, "createPlaylist"), ["local-playlists"]);
        state.online = None;
        state.last = Request::new("playlist", json!({"id":"1"}));
        ui.set_show_settings(true);
        assert_eq!(refresh(&mut state, "renamePlaylist"), ["local-playlists"]);
        assert_eq!(ui.get_heading(), "A");
        assert_eq!(
            refresh(&mut state, "deletePlaylist"),
            ["local-playlists", "playlists"]
        );
        assert_eq!(state.last.op, "playlists");
        assert!(ui.get_show_settings());
        assert_eq!(generation.load(Ordering::Relaxed), 7);
        Ok(())
    }
}

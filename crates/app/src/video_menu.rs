use super::*;

pub(super) fn label(item: &Item, plugins: &[(Manifest, bool)]) -> slint::SharedString {
    if !has_capability(plugins, &item.key.source, "videoMenu") {
        return Default::default();
    }
    match item.kind.as_str() {
        // Only tracks from older saved queues need a fallback. Folders opt in explicitly.
        "track" if item.video_menu.is_empty() => "收藏 / 标记".into(),
        "track" | "browse" => item.video_menu.as_str().into(),
        _ => Default::default(),
    }
}

#[derive(serde::Deserialize)]
struct Choice {
    id: String,
    title: String,
    #[serde(default)]
    selected: bool,
}

#[derive(Default)]
pub(super) struct VideoMenu {
    ticket: u64,
    target: Option<ResourceKey>,
    choices: Vec<Choice>,
}

impl VideoMenu {
    pub fn close(&mut self, ui: &AppWindow) {
        self.target = None;
        self.choices.clear();
        ui.set_show_video_menu(false);
        ui.set_video_choices(Default::default());
    }

    fn open(&mut self, ui: &AppWindow, jobs: &mpsc::Sender<Job>, item: &Item) {
        self.close(ui);
        self.ticket += 1;
        self.target = Some(item.key.clone());
        ui.set_video_menu_title(if item.video_menu.is_empty() {
            item.title.as_str().into()
        } else {
            format!("{} · {}", item.video_menu, item.title).into()
        });
        ui.set_show_video_menu(true);
        self.request(ui, jobs, "trackMenu", json!({"track":{"id":item.key.id}}));
    }

    fn request(&mut self, ui: &AppWindow, jobs: &mpsc::Sender<Job>, op: &str, args: Value) {
        let Some(key) = &self.target else { return };
        if jobs
            .send(Job {
                source: key.source.clone(),
                generation: self.ticket,
                request: Request::new(op, args),
            })
            .is_err()
        {
            self.close(ui);
            ui.invoke_notify_row("视频服务不可用".into());
        }
    }

    fn select(&mut self, ui: &AppWindow, jobs: &mpsc::Sender<Job>, index: i32) {
        if index < 0 {
            self.close(ui);
            return;
        }
        let Some(key) = &self.target else { return };
        let Some(choice) = self.choices.get(index as usize).filter(|c| !c.selected) else {
            return;
        };
        let args = json!({"track":{"id":key.id}, "id":choice.id});
        self.request(ui, jobs, "menuAction", args);
        self.close(ui);
    }

    pub fn finish(&mut self, ui: &AppWindow, reply: Reply) {
        if reply.generation != self.ticket
            || !self.target.as_ref().is_some_and(|key| {
                key.source == reply.source && reply.args["track"]["id"] == key.id
            })
        {
            return;
        }
        let result = reply.value.and_then(|v| {
            serde_json::from_value::<Vec<Choice>>(v)
                .ok()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| "没有可用的操作".to_owned())
        });
        match result {
            Ok(choices) => {
                ui.set_video_choices(ModelRc::new(VecModel::from(
                    choices
                        .iter()
                        .map(|c| VideoChoice {
                            title: c.title.as_str().into(),
                            selected: c.selected,
                        })
                        .collect::<Vec<_>>(),
                )));
                self.choices = choices;
            }
            Err(error) => {
                self.close(ui);
                ui.invoke_notify_row(error.into());
            }
        }
    }
}

impl UiState {
    pub(super) fn finish_video_action(
        &mut self,
        ui: &AppWindow,
        reply: Reply,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
    ) {
        let value = match reply.value {
            Ok(value) => value,
            Err(e) => {
                ui.invoke_notify_row(format!("操作失败 · {e}").into());
                return;
            }
        };
        ui.invoke_notify_row(value["message"].as_str().unwrap_or("操作完成").into());
        if value["removeFromPage"] != true
            || self.page_source != reply.source
            || self.last.op != "browse"
        {
            return;
        }
        // The response can arrive after a tab change. Match the original page key, never a row index.
        let Some(index) = self.items.iter().position(|item| {
            item.kind == "browse"
                && item.key.source == reply.source
                && reply.args["track"]["id"] == item.key.id
        }) else {
            return;
        };
        self.items.remove(index);
        self.update_rows(ui);
        ui.set_status(format!("{} 项", self.items.len()).into());
        if ui.get_more() {
            // The next page's first item shifted into the last loaded page. Refill that
            // page without discarding the rest of the grid or resetting its scroll position.
            self.next_offset = self.last.args["offset"].as_u64().unwrap_or(0);
            ui.set_busy(true);
            send(
                jobs,
                generation,
                &reply.source,
                "browse",
                self.last.args.clone(),
            );
        }
    }
}

pub(super) fn install(ui: &AppWindow, state: Rc<RefCell<UiState>>, jobs: mpsc::Sender<Job>) {
    let window = ui.as_weak();
    let selection = state.clone();
    let tx = jobs.clone();
    ui.on_choose_video_menu(move |index| {
        if let Some(ui) = window.upgrade() {
            selection.borrow_mut().video_menu.select(&ui, &tx, index);
        }
    });
    let window = ui.as_weak();
    ui.on_open_video_menu(move |index| {
        let Some(ui) = window.upgrade() else { return };
        let mut s = state.borrow_mut();
        let s = &mut *s;
        let item = if index < 0 {
            s.now_playing.as_ref()
        } else {
            s.items.get(index as usize)
        };
        if let Some(item) = item
            && !item.unavailable
            && !label(item, &s.plugins).is_empty()
        {
            s.video_menu.open(&ui, &jobs, item);
        }
    });
}

use super::Search;
use crate::*;

pub(crate) fn install(
    ui: &AppWindow,
    state: Rc<RefCell<UiState>>,
    jobs: mpsc::Sender<Job>,
    generation: Arc<AtomicU64>,
) {
    let weak = ui.as_weak();
    let st = state.clone();
    let job = jobs.clone();
    let page = generation.clone();
    ui.on_search(move |query, kind| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = st.borrow_mut();
        page.fetch_add(1, Ordering::Relaxed);
        s.clear_page(&ui);
        ui.set_search_page(true);
        let kind = navigation::KINDS
            .get(kind as usize)
            .copied()
            .unwrap_or("track");
        s.last = Request::new("search", json!({"query": query.trim(), "kind": kind}));
        ui.set_busy(true);
        ui.set_show_settings(false);
        ui.set_show_lyrics(false);
        if s.source == "local" || !s.begin_online(&ui, &job, &page) {
            send(&job, &page, &s.source, "search", s.last.args.clone());
        }
    });

    let debounce = slint::Timer::default();
    let weak = ui.as_weak();
    ui.on_suggest(move |query| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        s.clear_suggestions(&ui);
        if query.chars().count() < 2 || s.source == "local" || ui.get_anonymous_source() {
            debounce.stop();
            return;
        }
        s.suggest_query = query.to_string();
        let page = generation.load(Ordering::Relaxed);
        let generation = generation.clone();
        let state = state.clone();
        let jobs = jobs.clone();
        debounce.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(350),
            move || {
                let s = state.borrow();
                if generation.load(Ordering::Relaxed) == page && s.suggest_query == query.as_str() {
                    send(
                        &jobs,
                        &generation,
                        &s.source,
                        "suggest",
                        json!({"query":query.as_str()}),
                    );
                }
            },
        );
    });
}

impl UiState {
    pub(crate) fn clear_suggestions(&mut self, ui: &AppWindow) {
        self.suggest_query.clear();
        ui.set_suggestions(ModelRc::default());
    }

    pub(crate) fn begin_online(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
    ) -> bool {
        let kind = self.last.args["kind"].as_str().unwrap_or("track");
        let Some(search) = Search::new(&self.plugins, &self.source, kind) else {
            return false;
        };
        let mut choices = vec![slint::SharedString::from("全部音乐源")];
        choices.extend(search.sources.iter().map(|s| s.name.as_str().into()));
        ui.set_online_sources(ModelRc::new(VecModel::from(choices)));
        ui.set_online_index(0);
        ui.set_search_page(true);
        ui.set_can_filter(kind == "track" && !ui.get_video_feed());
        ui.set_can_download(search.sources.iter().any(|s| s.downloads));
        ui.set_page_account_actions(search.sources.iter().any(|s| s.likes));
        ui.set_heading(if self.source == "local" {
            "在线搜索".into()
        } else {
            format!("搜索结果 · {}", search.sources[0].name).into()
        });
        self.online = Some(search);
        self.request_pages(jobs, generation, false);
        self.show_search(ui);
        true
    }

    fn send_search_page(
        &self,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        source: &str,
        offset: u64,
    ) {
        let mut args = self.last.args.clone();
        args["offset"] = json!(offset);
        send(jobs, generation, source, "search", args);
    }

    pub(crate) fn request_pages(
        &mut self,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        guest_only: bool,
    ) {
        if let Some(search) = &mut self.online {
            for (source, offset) in search.requests(guest_only) {
                self.send_search_page(jobs, generation, &source, offset);
            }
        }
    }

    pub(crate) fn resume_pending_search(&self, jobs: &mpsc::Sender<Job>, generation: &AtomicU64) {
        // Signing out invalidates the old replies. Reissue only the in-flight page
        // after signOut on the same plugin worker, keeping results and filters.
        if self.last.op == "search"
            && let Some(search) = &self.online
            && let Some(offset) = search.pending_offset(&self.source)
        {
            self.send_search_page(jobs, generation, &self.source, offset);
        }
    }

    pub(crate) fn show_search(&mut self, ui: &AppWindow) {
        let Some(search) = &self.online else {
            return;
        };
        let guest_only = ui.get_can_filter() && ui.get_guest_only();
        self.items = search.visible(guest_only).cloned().collect();
        let pending = search.pending(guest_only);
        let errors = search.errors(guest_only);
        let mut status = format!("{} 项结果", self.items.len());
        if pending > 0 {
            status.push_str(&format!(" · {pending} 个源搜索中"));
        }
        if !errors.is_empty() {
            status.push_str(&format!(" · {}", errors.join("；")));
        }
        ui.set_status(status.into());
        let failed = !errors.is_empty() && self.items.is_empty() && pending == 0;
        ui.set_has_error(failed);
        ui.set_page_error(if failed {
            errors.join("；").into()
        } else {
            "".into()
        });
        ui.set_busy(self.items.is_empty() && pending > 0);
        ui.set_more(search.more(guest_only));
        ui.set_next_label(search.next_label(guest_only).into());
        ui.set_cards(!self.items.is_empty() && self.items.iter().all(|i| i.kind != "track"));
        self.update_rows(ui);
    }
}

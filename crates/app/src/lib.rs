#[cfg(target_os = "android")]
mod android;
mod cloud_upload;
mod covers;
mod download;
mod favorites;
mod heartbeat;
mod local_playlist;
mod login;
mod lyrics;
#[cfg(windows)]
mod mini_player;
mod navigation;
mod playlist_import;
mod preferences;
mod resume;
mod search;
mod sound;
#[cfg(all(test, feature = "ui-smoke"))]
#[path = "../tests/support/mod.rs"]
mod test_ui;
#[cfg(not(target_os = "android"))]
mod tray;
mod updates;
mod video_menu;
mod video_page;
#[cfg(windows)]
mod window_behavior;
mod workers;
use anyhow::Result;
use music_core::*;
use music_library::Library;
use music_player::{Command, PlaybackStart, Player, PlayerEvent, Video};
use music_plugin_host::{catalog, manifest};
use preferences::PlaybackSettings;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
slint::include_modules!();

impl From<PlaybackMode> for PlayerMode {
    fn from(mode: PlaybackMode) -> Self {
        match mode {
            PlaybackMode::Sequential => Self::Sequential,
            PlaybackMode::RepeatAll => Self::RepeatAll,
            PlaybackMode::RepeatOne => Self::RepeatOne,
            PlaybackMode::Shuffle => Self::Shuffle,
        }
    }
}

struct Job {
    source: String,
    request: Request,
    generation: u64,
}
struct Reply {
    source: String,
    op: String,
    args: Value,
    value: std::result::Result<Value, String>,
    generation: u64,
}
struct UiState {
    source: String,
    account_avatar: Option<ResourceKey>,
    account_generation: u64,
    page_source: String,
    online: Option<search::Search>,
    downloads: download::Downloads,
    download_selection: Option<download::Selection>,
    sources: Vec<String>,
    plugins: Vec<(Manifest, bool)>,
    catalog: Vec<catalog::Entry>,
    nav: Vec<Navigation>,
    page_links: Vec<Navigation>,
    page_tabs: Vec<Navigation>,
    items: Vec<Item>,
    local_playlist: local_playlist::LocalPlaylist,
    likes: HashMap<favorites::FavoriteKey, bool>,
    pending_likes: HashSet<favorites::FavoriteKey>,
    // The song shown in the player bar can differ from the queue cursor in heartbeat mode.
    now_playing: Option<Item>,
    resume: Option<resume::ResumePoint>,
    checking_current_like: bool,
    next_offset: u64,
    queue: Queue,
    normalize: bool,
    heartbeat: Option<heartbeat::Heartbeat>,
    heartbeat_generation: u64,
    resume_heartbeat: Option<String>,
    last: Request,
    playlists: Vec<Item>,
    import: playlist_import::Import,
    lyrics: lyrics::Lyrics,
    login_key: String,
    login_started: Option<Instant>,
    login_attempt: u64,
    login_method: String,
    #[cfg(target_os = "android")]
    open_login_on_ready: bool,
    last_poll: Option<Instant>,
    login_inflight: bool,
    suggest_query: String,
    playing: bool,
    previewing: bool,
    loaded: Option<ResourceKey>,
    play_generation: u64,
    // Present while advancing the queue. Failed sources can be tried again after a song plays.
    failed_queue_tracks: Option<HashSet<ResourceKey>>,
    video_page: video_page::VideoPage,
    video_menu: video_menu::VideoMenu,
}
fn has_capability(plugins: &[(Manifest, bool)], id: &str, cap: &str) -> bool {
    plugins
        .iter()
        .any(|(m, enabled)| *enabled && m.id == id && m.capabilities.iter().any(|c| c == cap))
}

impl UiState {
    fn accepts_account(&self, source: &str, generation: u64) -> bool {
        source == self.source && generation >= self.account_generation
    }

    fn new(queue: Queue, downloads: download::Downloads, plugins: Vec<(Manifest, bool)>) -> Self {
        Self {
            source: "local".into(),
            account_avatar: None,
            account_generation: 0,
            page_source: "local".into(),
            online: None,
            downloads,
            download_selection: None,
            sources: vec!["local".into()],
            plugins,
            catalog: Vec::new(),
            nav: local_nav(),
            page_links: vec![],
            page_tabs: vec![],
            items: vec![],
            local_playlist: Default::default(),
            likes: HashMap::new(),
            pending_likes: HashSet::new(),
            now_playing: None,
            resume: None,
            checking_current_like: false,
            next_offset: 0,
            queue,
            normalize: false,
            heartbeat: None,
            heartbeat_generation: 0,
            resume_heartbeat: None,
            last: Request::new("library", json!({})),
            playlists: vec![],
            import: Default::default(),
            lyrics: lyrics::Lyrics::default(),
            login_key: String::new(),
            login_started: None,
            login_attempt: 0,
            login_method: String::new(),
            #[cfg(target_os = "android")]
            open_login_on_ready: false,
            last_poll: None,
            login_inflight: false,
            suggest_query: String::new(),
            playing: false,
            previewing: false,
            loaded: None,
            play_generation: 0,
            failed_queue_tracks: None,
            video_page: Default::default(),
            video_menu: Default::default(),
        }
    }

    fn toggle_pause(&mut self, ui: &AppWindow, player: &mpsc::Sender<Command>) {
        self.playing = !self.playing;
        if !self.previewing
            && let Some(point) = &mut self.resume
        {
            point.start.paused = !self.playing;
        }
        let _ = player.send(Command::Pause(!self.playing));
        ui.set_playing(self.playing);
    }

    fn stream_started(&mut self, ui: &AppWindow, key: ResourceKey) {
        if self.previewing {
            finish_preview_load(ui, "");
        }
        self.loaded = Some(key);
        self.playing = !self.playback_start().paused;
        ui.set_playing(self.playing);
    }

    fn playback_ended(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
    ) {
        self.loaded = None;
        self.playing = false;
        ui.set_playing(false);
        ui.set_video_ended(ui.get_current_has_video());
        let duration = ui.get_duration() as f64;
        resume::set_timeline(ui, duration, duration);
        if std::mem::take(&mut self.previewing) {
            ui.set_version_preview(VersionPreview::default());
        } else {
            self.resume = None;
            self.failed_queue_tracks = None;
            self.heartbeat_resolved();
            if let Some(item) = self.advance_track(true, jobs) {
                play(ui, self, jobs, player, item, PlayKind::Queue);
            }
        }
    }

    fn engine_failed(&mut self, ui: &AppWindow, message: &str) {
        self.stop_heartbeat(ui);
        self.failed_queue_tracks = None;
        self.loaded = None;
        self.playing = false;
        ui.set_playing(false);
        ui.set_has_error(true);
        ui.set_status(message.into());
        finish_preview_load(ui, message);
    }

    fn track_failed(
        &mut self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        player: &mpsc::Sender<Command>,
        generation: u64,
        reason: &str,
    ) {
        if generation != self.play_generation {
            return;
        }
        let Some(item) = &self.now_playing else {
            return;
        };
        let mut message = format!("《{}》播放失败 · {reason}", item.title);
        self.play_generation += 1;
        self.loaded = None;
        self.playing = false;
        ui.set_playing(false);
        if self.previewing {
            finish_preview_load(ui, reason);
        } else if !self.playback_start().paused {
            if self.heartbeat.is_some() {
                self.resume = None;
                if self.skip_failed_heartbeat_track(ui, jobs, player, &message) {
                    return;
                }
                message.push_str(" · 心动模式已停止");
            } else if let Some(failed) = &mut self.failed_queue_tracks {
                failed.insert(item.key.clone());
                self.resume = None;
                let next = self.queue.advance_available(false, rand::random(), |t| {
                    playable(t, &self.plugins) && !failed.contains(&t.key)
                });
                if let Some(next) = next {
                    ui.invoke_notify_row(format!("{message} · 已跳过").into());
                    play(ui, self, jobs, player, next, PlayKind::Queue);
                    return;
                }
                self.failed_queue_tracks = None;
                message.push_str(" · 没有可继续播放的歌曲");
            } else if let Some(point) = &mut self.resume {
                point.start.paused = true;
            }
        }
        ui.set_has_error(true);
        ui.set_status(message.as_str().into());
        ui.invoke_notify_row(message.into());
    }

    fn clear_page(&mut self, ui: &AppWindow) {
        self.resume_heartbeat = None;
        self.items.clear();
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
        ui.set_has_error(false);
    }

    fn update_rows(&self, ui: &AppWindow) {
        let mut groups: Vec<CardGroup> = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            if let Some(group) = groups.last_mut()
                && group.title.as_str() == item.section
                && group.compact == item.compact
            {
                group.count += 1;
            } else {
                groups.push(CardGroup {
                    title: item.section.clone().into(),
                    start: index as i32,
                    count: 1,
                    compact: item.compact,
                });
            }
        }
        ui.set_card_groups(ModelRc::new(VecModel::from(groups)));
        let list: Vec<_> = self
            .items
            .iter()
            .map(|item| {
                let mut result = row(item, &self.plugins);
                let plugin = self
                    .plugins
                    .iter()
                    .find(|(m, enabled)| *enabled && m.id == item.key.source)
                    .map(|(m, _)| m);
                let anonymous =
                    plugin.is_some_and(|m| m.capabilities.iter().any(|c| c == "anonymous"));
                let can_download = plugin.is_some_and(|m| {
                    !m.media.is_empty() && m.capabilities.iter().any(|c| c == "download")
                });
                result.show_download = item.kind == "track" && can_download;
                result.account_actions = (item.kind == "track"
                    && (item.key.source == "local" || item.use_local_favorites))
                    || (matches!(item.kind.as_str(), "track" | "album")
                        && plugin.is_some_and(Manifest::supports_likes));
                let favorite = favorites::FavoriteKey::of(item);
                result.liked = item.kind == "track" && self.is_liked(&favorite);
                result.like_pending =
                    item.kind == "track" && self.pending_likes.contains(&favorite);
                if ui.get_local_playlist() {
                    result.subtitle = [
                        Some(self.source_name(&item.key.source)),
                        unavailable_reason(item, &self.plugins),
                        Some(result.subtitle.as_str()),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
                    .into();
                } else if self.online.is_some()
                    && let Some(m) = plugin
                {
                    let mut details = vec![m.name.as_str()];
                    if !result.subtitle.is_empty() {
                        details.push(result.subtitle.as_str());
                    }
                    if result.show_download && item.downloadable != Some(false) {
                        details.push(if anonymous && item.downloadable == Some(true) {
                            "免登录可下载"
                        } else if !anonymous {
                            "按账号确认"
                        } else {
                            "下载权限待确认"
                        });
                    }
                    result.subtitle = details.join(" · ").into();
                }
                if let Some(index) = self.downloads.index(&item.key) {
                    use download::Phase::*;
                    let phase = &self.downloads.0[index].phase;
                    result.download_blocked |= !matches!(phase, Failed(_));
                    result.download_state = match phase {
                        Queued => TrackDownloadState::Queued,
                        Active { .. } => TrackDownloadState::Downloading,
                        Complete => TrackDownloadState::Saved,
                        Failed(_) => TrackDownloadState::Retry,
                    };
                    result.download_hint = match phase {
                        Queued => "已加入下载队列，等待下载".into(),
                        Active { .. } => "正在下载，可在下载队列查看进度".into(),
                        Complete => "下载完成，已保存到本地音乐库".into(),
                        Failed(reason) => format!("下载失败，点击重试 · {reason}").into(),
                    };
                }
                result
            })
            .collect();
        ui.set_page_has_video(list.iter().any(|r| r.show_video));
        if ui.get_local_playlist() {
            ui.set_can_download(list.iter().any(|r| r.show_download));
        }
        let model = ui.get_rows();
        if model.row_count() == list.len()
            && model
                .iter()
                .zip(&list)
                .all(|(a, b)| a.resource == b.resource && a.kind == b.kind)
        {
            for (i, next) in list.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&next) {
                    model.set_row_data(i, next);
                }
            }
        } else {
            ui.set_rows(ModelRc::new(VecModel::from(list)));
        }
    }

    fn remove_visible_track(&mut self, ui: &AppWindow, key: &ResourceKey) {
        if ui.get_local_playlist() {
            self.local_playlist.tracks.retain(|t| t.key != *key);
            self.refresh_local_playlist(ui);
            return;
        }
        if let Some(i) = self.items.iter().position(|item| item.key == *key) {
            self.items.remove(i);
            self.next_offset = self.next_offset.saturating_sub(1);
            if let Some(rows) = ui.get_rows().as_any().downcast_ref::<VecModel<Row>>() {
                rows.remove(i);
            } else {
                self.update_rows(ui);
            }
            ui.set_status(format!("{} 项", self.items.len()).into());
        }
    }

    fn finish_playlist_edit(&mut self, ui: &AppWindow, reply: Reply) {
        let key = ResourceKey {
            source: reply.args["source"]
                .as_str()
                .unwrap_or(&reply.source)
                .to_owned(),
            id: reply.args["track"].as_str().unwrap_or_default().to_owned(),
        };
        let title = self
            .items
            .iter()
            .find(|item| item.key == key)
            .map(|item| format!("《{}》", item.title))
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
                if reply.op == "removeFromPlaylist" {
                    if self.page_source == "local"
                        && self.last.op == "playlist"
                        && self.last.args["id"] == reply.args["id"]
                    {
                        self.remove_visible_track(ui, &key);
                    }
                    format!("{title}已从{name}移除")
                } else if changed == false {
                    format!("{title}已在{name}中")
                } else {
                    format!("{title}已加入{name}")
                }
            }
        };
        ui.invoke_notify_row(message.into());
    }

    fn begin_online(&mut self, ui: &AppWindow, jobs: &mpsc::Sender<Job>, genr: &AtomicU64) -> bool {
        let kind = self.last.args["kind"].as_str().unwrap_or("track");
        let Some(search) = search::Search::new(&self.plugins, &self.source, kind) else {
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
        self.request_pages(jobs, genr, false);
        self.show_search(ui);
        true
    }

    fn request_pages(&mut self, jobs: &mpsc::Sender<Job>, genr: &AtomicU64, guest_only: bool) {
        if let Some(search) = self.online.as_mut() {
            for (source, offset) in search.requests(guest_only) {
                let mut args = self.last.args.clone();
                args["offset"] = json!(offset);
                send(jobs, genr, &source, "search", args);
            }
        }
    }

    fn show_search(&mut self, ui: &AppWindow) {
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
        ui.set_has_error(!errors.is_empty() && self.items.is_empty() && pending == 0);
        ui.set_busy(self.items.is_empty() && pending > 0);
        ui.set_more(search.more(guest_only));
        ui.set_next_label(search.next_label(guest_only).into());
        ui.set_cards(!self.items.is_empty() && self.items.iter().all(|i| i.kind != "track"));
        self.update_rows(ui);
    }
}

fn image_path(path: &str) -> slint::Image {
    if Path::new(path).is_file() {
        slint::Image::load_from_path(Path::new(path)).unwrap_or_default()
    } else {
        slint::Image::default()
    }
}
fn unavailable_reason(t: &Item, plugins: &[(Manifest, bool)]) -> Option<&'static str> {
    if t.key.source == "local" {
        return t.unavailable.then_some("本地文件缺失");
    }
    match plugins.iter().find(|(m, _)| m.id == t.key.source) {
        None => Some("来源未安装"),
        Some((_, false)) => Some("来源未启用"),
        Some(_) => t.unavailable.then_some("原曲不可用"),
    }
}
fn playable(t: &Item, plugins: &[(Manifest, bool)]) -> bool {
    unavailable_reason(t, plugins).is_none()
}
fn resource_label(key: &ResourceKey) -> slint::SharedString {
    format!("{}:{}", key.source, key.id).into()
}
fn row(t: &Item, plugins: &[(Manifest, bool)]) -> Row {
    Row {
        title: t.title.clone().into(),
        subtitle: if t.license.is_empty() {
            t.subtitle.clone()
        } else {
            format!("{} · {}", t.subtitle, t.license)
        }
        .into(),
        resource: resource_label(&t.key),
        kind: t.kind.clone().into(),
        cover: if !t.cover.starts_with("http") {
            image_path(&t.cover)
        } else {
            slint::Image::default()
        },
        disabled: if t.kind == "track" {
            !playable(t, plugins)
        } else {
            t.unavailable
        },
        recommended: t.heartbeat_recommendation,
        show_video: t.kind == "track" && has_capability(plugins, &t.key.source, "video"),
        video_menu: video_menu::label(t, plugins),
        show_download: false,
        account_actions: true,
        liked: false,
        like_pending: false,
        download_blocked: t.downloadable == Some(false),
        download_hint: if t.downloadable == Some(false) {
            "音乐源未开放这首歌的下载"
        } else {
            "下载到本地音乐库"
        }
        .into(),
        download_state: TrackDownloadState::Ready,
        album: t.album.clone().into(),
        duration: format!(
            "{:02}:{:02}",
            t.duration_ms / 60000,
            t.duration_ms / 1000 % 60
        )
        .into(),
    }
}
fn prepare_items(
    items: &mut [Item],
    plugins: &[(Manifest, bool)],
    source: &str,
    covers: &mpsc::SyncSender<covers::Cover>,
    generation: u64,
) {
    for item in items {
        if source != "local" || item.key.source.is_empty() {
            item.key.source = source.to_owned();
        }
        item.use_local_favorites = source == "local" && item.key.source != "local";
        if item.key.source == "local" {
            continue;
        }
        let Some((manifest, _)) = plugins
            .iter()
            .find(|(m, on)| *on && m.id == item.key.source)
        else {
            item.cover.clear();
            continue;
        };
        let domains = &manifest.media;
        if !music_plugin_host::media_allowed(&item.cover, domains) {
            item.cover.clear();
        } else {
            let _ = covers.try_send(covers::Cover {
                key: covers::CoverKey::Item(item.key.clone()),
                url: item.cover.clone(),
                domains: domains.to_vec(),
                generation,
            });
        }
    }
}

fn local_nav() -> Vec<Navigation> {
    vec![
        ("歌曲", "library", json!({"kind":"track"})),
        ("专辑", "library", json!({"kind":"album"})),
        ("歌手", "library", json!({"kind":"artist"})),
        ("喜欢的歌曲", "liked", json!({})),
        ("本地歌单", "playlists", json!({})),
    ]
    .into_iter()
    .map(|(title, op, args)| Navigation {
        title: title.into(),
        op: op.into(),
        args,
    })
    .collect()
}
fn send(tx: &mpsc::Sender<Job>, generation: &AtomicU64, source: &str, op: &str, args: Value) {
    let _ = tx.send(Job {
        source: source.into(),
        request: Request::new(op, args),
        generation: generation.load(Ordering::Relaxed),
    });
}
fn video_feed(state: &UiState) -> bool {
    has_capability(&state.plugins, &state.source, "videoFeed")
        && has_capability(&state.plugins, &state.source, "video")
}
fn show_nav(ui: &AppWindow, state: &UiState) {
    ui.set_video_feed(video_feed(state));
    ui.set_nav(ModelRc::new(VecModel::from(
        state
            .nav
            .iter()
            .map(|n| Nav {
                title: n.title.clone().into(),
            })
            .collect::<Vec<_>>(),
    )));
}
fn show_page_navigation(ui: &AppWindow, state: &mut UiState, links: Vec<Navigation>) {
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
    let active = state.page_tabs.iter().position(|tab|tab.op == state.last.op && tab.args == args)
        .or_else(||state.page_tabs.iter().position(|tab| {
            // Keep the same view selected when a plugin's :0 page advances.
            if tab.op != "browse" || state.last.op != "browse" {return false;}
            let base = tab.args["page"].as_str().and_then(|p|p.strip_suffix(":0"));
            let page = state.last.args["page"].as_str().and_then(|p|p.rsplit_once(':'));
            matches!((base,page),(Some(base),Some((current,offset))) if base==current && !offset.is_empty() && offset.bytes().all(|b|b.is_ascii_digit()))
        }));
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
fn refresh_queue(ui: &AppWindow, state: &UiState) {
    ui.set_queue(ModelRc::new(VecModel::from(
        state
            .queue
            .items
            .iter()
            .map(|t| row(t, &state.plugins))
            .collect::<Vec<_>>(),
    )));
}
#[derive(Clone, Copy, PartialEq)]
enum PlayKind {
    Audio,
    Queue,
    Resume(PlaybackStart),
    Video,
    Preview,
}

fn finish_preview_load(ui: &AppWindow, error: &str) {
    let preview = ui.get_version_preview();
    if !preview.resource.is_empty() {
        ui.set_version_preview(VersionPreview {
            loading: false,
            error: error.into(),
            ..preview
        });
    }
}

const ENGINE_UNAVAILABLE: &str = "播放引擎不可用，请检查 libmpv 路径后重启";

fn play(
    ui: &AppWindow,
    state: &mut UiState,
    tx: &mpsc::Sender<Job>,
    player: &mpsc::Sender<Command>,
    item: Item,
    kind: PlayKind,
) {
    if !playable(&item, &state.plugins) {
        return;
    }
    state.play_generation += 1;
    if kind == PlayKind::Queue {
        state.failed_queue_tracks.get_or_insert_with(HashSet::new);
    } else {
        state.failed_queue_tracks = None;
    }
    ui.set_video_ended(false);
    ui.set_current_has_video(has_capability(&state.plugins, &item.key.source, "video"));
    ui.set_current_video_menu(video_menu::label(&item, &state.plugins));
    state.video_menu.close(ui);
    ui.set_video_frame(slint::Image::default());
    if kind == PlayKind::Video {
        ui.set_show_lyrics(false);
    }
    state.previewing = kind == PlayKind::Preview;
    if state.previewing {
        state.cancel_heartbeat_advance();
        ui.set_version_preview(VersionPreview {
            resource: resource_label(&item.key),
            loading: true,
            ..Default::default()
        });
    } else {
        state.heartbeat_track(&item);
        ui.set_version_preview(VersionPreview::default());
    }
    let mut args = json!({"id":item.key.id});
    let start = match kind {
        PlayKind::Resume(start) => start,
        PlayKind::Video if state.loaded.as_ref() == Some(&item.key) => PlaybackStart {
            position: ui.get_position() as f64,
            paused: false,
        },
        _ => PlaybackStart::default(),
    };
    if kind == PlayKind::Video {
        args["video"] = json!(true);
    }
    if !state.previewing {
        state.resume = Some(resume::ResumePoint {
            item: item.clone(),
            start,
        });
    }
    resume::set_timeline(
        ui,
        start.position,
        (item.duration_ms as f64 / 1000.).max(start.position),
    );
    state.loaded = None;
    state.playing = false;
    ui.set_playing(false);
    if player.send(Command::Stop).is_err() {
        state.engine_failed(ui, ENGINE_UNAVAILABLE);
        return;
    }
    ui.set_now_title(item.title.clone().into());
    if state.now_playing.as_ref().map(favorites::FavoriteKey::of)
        != Some(favorites::FavoriteKey::of(&item))
    {
        state.checking_current_like = false;
    }
    state.now_playing = Some(item.clone());
    ui.set_now_artist(item.subtitle.clone().into());
    ui.set_now_cover(row(&item, &state.plugins).cover);
    state.lyrics.clear(ui);
    ui.set_busy(true);
    if tx
        .send(Job {
            source: item.key.source,
            request: Request::new("resolve", args),
            generation: state.play_generation,
        })
        .is_err()
    {
        let message = "音乐源服务不可用，请重新打开播放器";
        ui.set_busy(false);
        ui.set_status(message.into());
        finish_preview_load(ui, message);
        return;
    }
    if !state.previewing {
        state.request_heartbeat(tx);
    }
    state.request_current_like(ui, tx);
}
fn plugin_list(dir: &Path, db: &Library) -> Vec<(Manifest, bool)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let p = e.ok()?.path();
            if p.extension()?.to_str()? != "zip" {
                return None;
            }
            let m = manifest(&std::fs::read(p).ok()?).ok()?;
            let enabled = db.get(&format!("disabled:{}", m.id)) != true;
            Some((m, enabled))
        })
        .collect()
}
pub fn run() -> Result<()> {
    let root = std::env::var_os("MUSIC_API_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            directories::ProjectDirs::from("org", "music-api", "MusicPlayer")
                .map(|p| p.data_dir().to_path_buf())
        })
        .ok_or_else(|| anyhow::anyhow!("无法确定数据目录"))?;
    run_at(root)
}
pub fn run_at(root: PathBuf) -> Result<()> {
    let ui = AppWindow::new()?;
    #[cfg(target_os = "android")]
    android::fonts::configure();
    ui.set_mobile_platform(cfg!(target_os = "android"));
    #[cfg(windows)]
    window_behavior::install(&ui);
    let library = Library::open(&root)?;
    updates::install(&ui);
    let location = navigation::Location::read(&library);
    #[cfg(not(target_os = "android"))]
    tray::install(&ui, &library, root.clone());
    #[cfg(windows)]
    mini_player::install(&ui, &library, root.clone())?;
    let initial = PlaybackSettings::read(&library);
    let preferences = Rc::new(Cell::new(initial));
    let saved_preferences = Rc::new(Cell::new(initial));
    ui.invoke_set_player_volume(initial.volume);
    if initial.muted {
        ui.invoke_set_player_volume(0.);
    }
    let resume_point = resume::ResumePoint::read(&library);
    let restored: Queue = serde_json::from_value(library.get("queue")).unwrap_or_default();
    ui.set_dark(library.get("dark").as_bool().unwrap_or(true));
    ui.set_playback_mode(restored.playback_mode().into());
    let plugin_dir = root.join("plugins");
    std::fs::create_dir_all(&plugin_dir)?;
    let plugins = plugin_list(&plugin_dir, &library);
    let state = Rc::new(RefCell::new(UiState::new(
        restored,
        download::Downloads::restore(library.get("download-queue")),
        plugins,
    )));
    let (tx, rx) = mpsc::channel::<Job>();
    let (out_tx, out_rx) = mpsc::channel::<Reply>();
    let generation = Arc::new(AtomicU64::new(1));
    let cancel = Arc::new(AtomicBool::new(false));
    let (cover_tx, cover_rx) = covers::worker(root.join("cover-cache"), generation.clone());
    let library = Arc::new(Mutex::new(library));
    let (progress_tx, progress_rx) = mpsc::channel();
    let download_tx = download::worker(
        root.join("downloads"),
        library.clone(),
        out_tx.clone(),
        progress_tx,
    );
    let (cloud_reply, cloud_rx) = mpsc::channel();
    let cloud_stop = Arc::new(AtomicBool::new(false));
    let cloud_updates = cloud_upload::install(
        &ui,
        state.clone(),
        library.clone(),
        tx.clone(),
        cloud_rx,
        cloud_stop.clone(),
    );
    workers::Workers {
        root: root.clone(),
        library: library.clone(),
        generation: generation.clone(),
        out: out_tx,
        download_tx,
        cloud_reply,
    }
    .start(rx, cancel.clone());
    let player = Rc::new(Player::start(
        std::env::var_os("MUSIC_API_MPV").as_deref().map(Path::new),
    ));
    let ptx = player.commands.clone();
    video_page::install(&ui, state.clone(), player.clone(), preferences.clone());
    playlist_import::install(
        &ui,
        state.clone(),
        tx.clone(),
        ptx.clone(),
        generation.clone(),
    );
    let sound = sound::Sound::install(&ui, Library::open(&root)?, state.clone(), ptx.clone());
    let _ = ptx.send(Command::Volume(ui.get_volume_level() as f64));
    {
        let mut s = state.borrow_mut();
        update_plugins(&ui, &mut s);
        let source = location
            .as_ref()
            .map_or("local", |l| l.source.as_str())
            .to_owned();
        s.open_source(&ui, &tx, &generation, &source, location);
        if let Some(point) = resume_point {
            point.restore(&ui, &mut s, &tx, &ptx);
        }
        refresh_queue(&ui, &s);
        s.schedule_downloads(&ui, &tx, &generation);
    }
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_select_source(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = st.borrow_mut();
        let Some(source) = s.sources.get(index as usize).cloned() else {
            return;
        };
        s.open_source(&ui, &job, &genr, &source, None);
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_search(move |query, kind| {
        if let Some(ui) = weak.upgrade() {
            ui.set_suggestions(ModelRc::default());
            let mut s = st.borrow_mut();
            s.suggest_query.clear();
            genr.fetch_add(1, Ordering::Relaxed);
            s.clear_page(&ui);
            ui.set_search_page(true);
            s.last = Request::new("search", json!({
                "query": query.trim(),
                "kind": (["track", "album", "artist", "playlist"].get(kind as usize).unwrap_or(&"track"))
            }));
            ui.set_busy(true);
            ui.set_show_settings(false);
            ui.set_show_lyrics(false);
            if s.source == "local" || !s.begin_online(&ui, &job, &genr) {
                send(&job, &genr, &s.source, &s.last.op, s.last.args.clone());
            }
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    ui.on_playlist_filter_changed(move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_local_playlist()
        {
            st.borrow_mut().filter_local_playlist(&ui);
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    ui.on_online_source(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = st.borrow_mut();
        if let Some(search) = &mut s.online {
            search.selected =
                (index > 0 && index as usize <= search.sources.len()).then(|| index as usize - 1);
            ui.set_online_index(index);
            s.show_search(&ui);
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    ui.on_filter_changed(move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().show_search(&ui);
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_navigate(move |i| {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().navigate(&ui, &job, &genr, i);
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    let pc = ptx.clone();
    video_menu::install(&ui, state.clone(), tx.clone());
    ui.on_row_action(move |i, action| {
        if let Some(ui) = weak.upgrade() {
            let mut s = st.borrow_mut();
            let Some(item) = s.items.get(i as usize).cloned() else {
                return;
            };
            match action.as_str() {
                "download"
                    if item.kind == "track"
                        && item.downloadable != Some(false)
                        && has_capability(&s.plugins, &item.key.source, "download") =>
                {
                    s.choose_download_quality(&ui, &job, &genr, item);
                }
                "open-track-folder" if item.kind == "track" && item.key.source == "local" => {
                    send(&job, &genr, "local", "openTrackFolder", json!({"id":item.key.id}));
                }
                "details" if item.kind == "track" => {
                    s.open_track_details(&ui, &job, item);
                }
                "open" | "watch" | "video" if item.kind == "track" => {
                    let video = action == "video";
                    if !playable(&item, &s.plugins)
                        || (action != "open" && !has_capability(&s.plugins, &item.key.source, "video"))
                    {
                        return;
                    }
                    if action == "watch" {
                        ui.set_show_lyrics(true);
                        if s.loaded.as_ref() == Some(&item.key) {
                            return;
                        }
                    }
                    if !video && s.on_heartbeat_page(&ui) {
                        s.start_heartbeat(&ui, &job, &pc, Some(&item.key));
                        return;
                    }
                    s.stop_heartbeat(&ui);
                    s.replace_queue_from_page();
                    s.queue.index = s.queue.items.iter().position(|t| t.key == item.key);
                    refresh_queue(&ui, &s);
                    play(&ui, &mut s, &job, &pc, item, if video { PlayKind::Video } else { PlayKind::Audio });
                }
                "open" => {
                    genr.fetch_add(1, Ordering::Relaxed);
                    s.clear_page(&ui);
                    s.page_source = item.key.source.clone();
                    let args = if item.kind == "browse" {
                        json!({"page":item.key.id})
                    } else {
                        json!({"id":item.key.id})
                    };
                    s.last = Request::new(&item.kind, args);
                    ui.set_heading(item.title.into());
                    ui.set_busy(true);
                    send(
                        &job,
                        &genr,
                        &item.key.source,
                        &s.last.op,
                        s.last.args.clone(),
                    );
                }
                "add" if item.kind == "track" && playable(&item, &s.plugins) => {
                    if (item.key.source == "local" || ui.get_local_playlist())
                        && let Some(p) = ui
                            .get_playlist_index()
                            .checked_sub(1)
                            .and_then(|i| s.playlists.get(i as usize))
                    {
                        local_playlist::add_track(&job, &genr, p, &item);
                    } else {
                        ui.invoke_notify_row(format!("《{}》已加入播放队列", item.title).into());
                        if !s.on_heartbeat_page(&ui) {
                            s.stop_heartbeat(&ui);
                        }
                        s.queue.album_origin = None;
                        s.queue.items.push(item);
                        refresh_queue(&ui, &s);
                    }
                }
                "remove" if s.page_source == "local" && s.last.op == "playlist" => {
                    send(
                        &job,
                        &genr,
                        "local",
                        "removeFromPlaylist",
                        json!({"id":s.last.args["id"],"track":item.key.id,"source":item.key.source}),
                    );
                }
                "like" | "unlike" if item.kind == "album" => {
                    send(
                        &job,
                        &genr,
                        &item.key.source,
                        "saveAlbum",
                        json!({"id":item.key.id,"on":action=="like"}),
                    );
                }
                "like" | "unlike" if item.kind == "track" => {
                    s.set_track_liked(&ui, &job, &item, action == "like");
                }
                _ => {}
            }
        }
    });
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_row_playlist_add(move |row, playlist| {
        let s = st.borrow();
        if let Some(item) = s
            .items
            .get(row as usize)
            .filter(|item| item.kind == "track")
            && let Some(target) = s.playlists.get(playlist as usize)
        {
            local_playlist::add_track(&job, &genr, target, item);
        }
    });
    local_playlist::install_context_actions(&ui, state.clone(), tx.clone(), generation.clone());
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let pc = ptx.clone();
    ui.on_queue_action(move |i, a| {
        if let Some(ui) = weak.upgrade() {
            let mut s = st.borrow_mut();
            if a == "remove" {
                if !s.previewing && s.queue.index == Some(i as usize) {
                    s.cancel_heartbeat_advance();
                    let _ = pc.send(Command::Stop);
                    s.play_generation += 1;
                    s.loaded = None;
                    s.playing = false;
                    ui.set_playing(false);
                    s.clear_now_playing(&ui);
                }
                s.queue.remove(i as usize);
                if s.heartbeat.is_some() && s.queue.items.is_empty() {
                    s.stop_heartbeat(&ui);
                    s.queue.items.clear();
                    s.queue.index = None;
                } else {
                    s.request_heartbeat(&job);
                }
                refresh_queue(&ui, &s);
            } else if matches!(a.as_str(), "play" | "video")
                && let Some(t) = s.queue.items.get(i as usize).cloned()
                && playable(&t, &s.plugins)
                && (a != "video" || has_capability(&s.plugins, &t.key.source, "video"))
            {
                s.queue.index = Some(i as usize);
                play(
                    &ui,
                    &mut s,
                    &job,
                    &pc,
                    t,
                    if a == "video" {
                        PlayKind::Video
                    } else {
                        PlayKind::Audio
                    },
                );
            }
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let jobs = tx.clone();
    let genr = generation.clone();
    ui.on_download_action(move |index, action| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut s = st.borrow_mut();
        let index = index as usize;
        let Some(entry) = s.downloads.0.get(index) else {
            return;
        };
        match action.as_str() {
            "retry" if matches!(entry.phase, download::Phase::Failed(_)) => {
                let item = entry.item.clone();
                let quality = entry.quality;
                s.downloads.enqueue(item, quality);
            }
            "remove" if !matches!(entry.phase, download::Phase::Active { .. }) => {
                s.downloads.0.remove(index);
            }
            _ => return,
        }
        s.schedule_downloads(&ui, &jobs, &genr);
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let jobs = tx.clone();
    let genr = generation.clone();
    ui.on_download_quality_chosen(move |index| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut s = st.borrow_mut();
        let Some(selection) = s.download_selection.take() else {
            return;
        };
        ui.set_show_download_quality(false);
        if index == 0 {
            s.enqueue_download(&ui, &jobs, &genr, selection.item, None);
        } else if index > 0
            && let Some(&quality) = selection.qualities.get(index as usize - 1)
        {
            s.enqueue_download(&ui, &jobs, &genr, selection.item, Some(quality));
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    let pc = ptx.clone();
    let c = cancel.clone();
    ui.on_action(move |a| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = st.borrow_mut();
        match a.as_str() {
            "pause" => {
                s.cancel_heartbeat_advance();
                if s.loaded.is_none() {
                    if let Some(point) = s.resume.clone().filter(|_| !s.previewing) {
                        let start = PlaybackStart {
                            paused: false,
                            ..point.start
                        };
                        play(&ui, &mut s, &job, &pc, point.item, PlayKind::Resume(start));
                    } else if let Some(t) = s
                        .queue
                        .index
                        .and_then(|i| s.queue.items.get(i).cloned())
                        .filter(|t| playable(t, &s.plugins))
                        .or_else(|| s.advance_available(false))
                    {
                        play(&ui, &mut s, &job, &pc, t, PlayKind::Audio);
                    }
                } else {
                    s.toggle_pause(&ui, &pc);
                }
            }
            "next" | "previous" => {
                s.failed_queue_tracks = None;
                let item = if a == "previous" {
                    let before = s.queue.index.unwrap_or(0).saturating_sub(1);
                    let index = s
                        .queue
                        .items
                        .iter()
                        .take(before.saturating_add(1))
                        .rposition(|t| playable(t, &s.plugins));
                    if let Some(i) = index {
                        s.queue.index = Some(i);
                    }
                    index.and_then(|i| s.queue.items.get(i).cloned())
                } else {
                    s.advance_track(false, &job)
                };
                if let Some(t) = item {
                    let kind = if a == "next" {
                        PlayKind::Queue
                    } else {
                        PlayKind::Audio
                    };
                    play(&ui, &mut s, &job, &pc, t, kind);
                }
            }
            "cycle-mode" | "shuffle" => {
                s.change_playback_mode(&ui, &job, &pc, a == "shuffle");
            }
            "favorite-current" => s.toggle_current_favorite(&ui, &job),
            "play-all" => {
                if s.on_heartbeat_page(&ui) {
                    let seed = s
                        .items
                        .iter()
                        .find(|t| t.kind == "track" && !t.unavailable)
                        .map(|t| t.key.clone());
                    if let Some(seed) = seed {
                        s.start_heartbeat(&ui, &job, &pc, Some(&seed));
                    }
                    return;
                }
                s.stop_heartbeat(&ui);
                s.failed_queue_tracks = None;
                s.replace_queue_from_page();
                s.queue.index = None;
                if let Some(t) = s.advance_available(false) {
                    refresh_queue(&ui, &s);
                    play(&ui, &mut s, &job, &pc, t, PlayKind::Queue);
                }
            }
            "library" => {
                s.clear_page(&ui);
                genr.fetch_add(1, Ordering::Relaxed);
                s.last = Request::new(
                    if s.source == "local" {
                        "library"
                    } else {
                        "liked"
                    },
                    json!({}),
                );
                ui.set_busy(true);
                ui.set_show_settings(false);
                ui.set_show_lyrics(false);
                send(&job, &genr, &s.source, &s.last.op, s.last.args.clone());
            }
            "retry-page"
                if ui.get_video_feed() && matches!(s.last.op.as_str(), "home" | "browse") =>
            {
                genr.fetch_add(1, Ordering::Relaxed);
                ui.set_busy(true);
                ui.set_has_error(false);
                send(&job, &genr, &s.page_source, &s.last.op, s.last.args.clone());
            }
            "more" if ui.get_busy() || !ui.get_more() => {}
            "more" if s.online.is_some() => {
                s.request_pages(&job, &genr, ui.get_can_filter() && ui.get_guest_only());
                s.show_search(&ui);
            }
            "more" => {
                let mut req = s.last.clone();
                req.args["offset"] = json!(s.next_offset);
                ui.set_busy(true);
                send(&job, &genr, &s.page_source, &req.op, req.args);
            }
            "save-album" | "unsave-album" => {
                if s.last.op == "album" {
                    send(
                        &job,
                        &genr,
                        &s.page_source,
                        "saveAlbum",
                        json!({"id":s.last.args["id"],"on":a=="save-album"}),
                    );
                }
            }
            "scan" => {
                ui.set_busy(true);
                send(&job, &genr, "local", "scan", json!({}));
            }
            "cancel-scan" => {
                c.store(true, Ordering::Relaxed);
            }
            "add-folder" => {
                #[cfg(target_os = "android")]
                if let Err(error) = android::pick_files(false) {
                    ui.invoke_notify_row(error.to_string().into());
                }
                #[cfg(not(target_os = "android"))]
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    ui.set_busy(true);
                    send(&job, &genr, "local", "scan", json!({"path":p}));
                }
            }
            "import" => {
                #[cfg(target_os = "android")]
                if let Err(error) = android::pick_files(true) {
                    ui.invoke_notify_row(error.to_string().into());
                }
                #[cfg(not(target_os = "android"))]
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("JavaScript 插件包", &["zip"])
                    .pick_file()
                {
                    send(&job, &genr, "local", "install", json!({"path":p}));
                }
            }
            a if a == "login" || a.starts_with("login-method:") => {
                if s.source == "netease" {
                    s.stop_heartbeat(&ui);
                }
                let method = a.strip_prefix("login-method:").and_then(|v| v.parse().ok());
                s.begin_login(&ui, &job, &genr, method);
            }
            #[cfg(target_os = "android")]
            "open-login-app" => login::open_app(&ui, &s),
            "cancel-login" => {
                s.login_started = None;
                s.login_key.clear();
                login::clear(&ui);
                ui.set_show_login(false);
                send(&job, &genr, &s.source, "loginCancel", json!({}));
            }
            "logout" => {
                s.account_generation = genr.fetch_add(1, Ordering::Relaxed) + 1;
                if s.source == "netease" {
                    s.stop_heartbeat(&ui);
                    ui.set_heartbeat_playlist_id("".into());
                }
                s.login_started = None;
                s.login_key.clear();
                login::clear(&ui);
                send(&job, &genr, &s.source, "signOut", json!({}));
                ui.set_account_name("登录".into());
                s.account_avatar = None;
                ui.set_account_avatar(slint::Image::default());
                if ui.get_video_feed() {
                    s.navigate(&ui, &job, &genr, 0);
                }
            }
            _ => {}
        }
    });
    ui.set_catalog_url(catalog::DEFAULT_URL.into());
    let (catalog_tx, catalog_rx) = mpsc::channel();
    let weak = ui.as_weak();
    let st = state.clone();
    ui.on_catalog_action(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_catalog_busy() {
            return;
        }
        let address = ui.get_catalog_url().to_string();
        let entry = if index < 0 {
            None
        } else {
            let Some(entry) = st.borrow().catalog.get(index as usize).cloned() else {
                return;
            };
            Some(entry)
        };
        if index < 0 {
            st.borrow_mut().catalog.clear();
            ui.set_catalog_rows(ModelRc::default());
        }
        ui.set_catalog_busy(true);
        ui.set_catalog_status(
            if entry.is_some() {
                "正在下载并校验插件…"
            } else {
                "正在读取在线地址…"
            }
            .into(),
        );
        let sender = catalog_tx.clone();
        std::thread::spawn(move || {
            let _ =
                sender.send(catalog::load(&address, entry.as_ref()).map_err(|e| format!("{e:#}")));
        });
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    let pc = ptx.clone();
    ui.on_plugin_action(move |i, a| {
        if let Some(ui) = weak.upgrade() {
            let mut s = st.borrow_mut();
            if let Some((m, _)) = s.plugins.get(i as usize).cloned() {
                if m.id == "netease" {
                    s.stop_heartbeat(&ui);
                    ui.set_heartbeat_playlist_id("".into());
                }
                genr.fetch_add(1, Ordering::Relaxed);
                s.forget_source_likes(&m.id);
                if s.now_playing.as_ref().is_some_and(|t| t.key.source == m.id)
                    || (!s.previewing
                        && s.queue
                            .index
                            .and_then(|i| s.queue.items.get(i))
                            .is_some_and(|t| t.key.source == m.id))
                {
                    s.play_generation += 1;
                    s.loaded = None;
                    s.playing = false;
                    let _ = pc.send(Command::Stop);
                    ui.set_playing(false);
                    s.clear_now_playing(&ui);
                }
                send(&job, &genr, "local", a.as_str(), json!({"id":m.id}));
            }
        }
    });
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_playlist_create(move |name| {
        if !name.trim().is_empty() {
            send(
                &job,
                &genr,
                "local",
                "createPlaylist",
                json!({"name":name.as_str()}),
            );
        }
    });
    let job = tx.clone();
    let genr = generation.clone();
    let st = state.clone();
    let weak = ui.as_weak();
    ui.on_playlist_manage(move |name, op| {
        if let Some(ui) = weak.upgrade() {
            let s = st.borrow();
            if let Some(p) = ui
                .get_playlist_index()
                .checked_sub(1)
                .and_then(|i| s.playlists.get(i as usize))
            {
                if op == "renamePlaylist" && name.trim().is_empty() {
                    return;
                }
                send(
                    &job,
                    &genr,
                    "local",
                    op.as_str(),
                    json!({"id":p.key.id,"name":name.as_str()}),
                );
                send(&job, &genr, "local", "local-playlists", json!({}));
                send(&job, &genr, "local", "playlists", json!({}));
            }
        }
    });
    let job = tx.clone();
    let genr = generation.clone();
    let st = state.clone();
    ui.on_quality(move |q| {
        let s = st.borrow();
        if s.source != "local" {
            send(
                &job,
                &genr,
                &s.source,
                "settings",
                json!({"quality":q.as_str()}),
            );
        }
    });
    let pc = ptx.clone();
    let st = state.clone();
    ui.on_seek(move |v| {
        let mut s = st.borrow_mut();
        if !s.previewing
            && let Some(point) = &mut s.resume
        {
            point.start.position = v.max(0.) as f64;
        }
        if s.loaded.is_some() {
            let _ = pc.send(Command::Seek(v as f64));
        }
    });
    let pc = ptx.clone();
    let levels = preferences.clone();
    ui.on_volume(move |v| {
        let mut settings = levels.get();
        settings.muted = v <= 0.;
        if !settings.muted {
            settings.volume = v;
        }
        levels.set(settings);
        let _ = pc.send(Command::Volume(v as f64));
    });
    let debounce = Rc::new(slint::Timer::default());
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_suggest(move |query| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = st.borrow_mut();
        s.suggest_query = query.to_string();
        if query.chars().count() < 2 || s.source == "local" || ui.get_anonymous_source() {
            ui.set_suggestions(ModelRc::default());
            debounce.stop();
            return;
        }
        let source = s.source.clone();
        let job = job.clone();
        let genr = genr.clone();
        debounce.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(350),
            move || {
                send(
                    &job,
                    &genr,
                    &source,
                    "suggest",
                    json!({"query":query.as_str()}),
                );
            },
        );
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_page_link(move |i| {
        if let Some(ui) = weak.upgrade() {
            let mut s = st.borrow_mut();
            if let Some(n) = s.page_links.get(i as usize).cloned() {
                genr.fetch_add(1, Ordering::Relaxed);
                if ui.get_video_feed() {
                    s.clear_page(&ui);
                    ui.set_heading(n.title.into());
                }
                s.last = Request::new(&n.op, n.args);
                ui.set_busy(true);
                ui.set_show_lyrics(false);
                send(&job, &genr, &s.page_source, &s.last.op, s.last.args.clone());
            }
        }
    });
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    ui.on_page_tab(move |i| {
        if let Some(ui) = weak.upgrade() {
            let mut s = st.borrow_mut();
            if ui.get_page_tab_index() == i && !ui.get_busy() {
                return;
            }
            if let Some(n) = s.page_tabs.get(i as usize).cloned() {
                genr.fetch_add(1, Ordering::Relaxed);
                if ui.get_video_feed() {
                    let tabs = ui.get_page_tabs();
                    s.clear_page(&ui);
                    ui.set_page_tab_index(i);
                    ui.set_page_tabs(tabs);
                }
                if let Some(index) = s.nav.iter().position(|v| v.op == n.op && v.args == n.args) {
                    ui.set_nav_index(index as i32);
                }
                s.last = Request::new(&n.op, n.args);
                ui.set_busy(true);
                send(&job, &genr, &s.page_source, &s.last.op, s.last.args.clone());
            }
        }
    });
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let st = state.clone();
    let job = tx.clone();
    let genr = generation.clone();
    let pc = ptx.clone();
    #[cfg(feature = "ui-smoke")]
    let mut capture_download = std::env::var_os("MUSIC_API_CAPTURE_DOWNLOAD").is_some();
    let mut saved = Instant::now();
    let mut last_location = Value::Null;
    let mut last_resume = Value::Null;
    let mut catalog_file: Option<tempfile::NamedTempFile> = None;
    let settings = preferences.clone();
    let last_written = saved_preferences.clone();
    let live_player = player.clone();
    let mut last_normalization = music_player::Normalization::Off;
    #[cfg(target_os = "android")]
    let android_events = android::events();
    #[cfg(target_os = "android")]
    let mut last_android_state = None;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            #[cfg(target_os = "android")]
            {
                for (operation, value) in android_events.try_iter() {
                    match operation.as_str() {
                        "resume" => st.borrow_mut().last_poll = None,
                        "music" => {
                            ui.set_busy(true);
                            send(&job, &genr, "local", "scan", json!({"path":value}));
                        }
                        "plugin" => send(&job, &genr, "local", "install", json!({"path":value})),
                        "play" if !ui.get_playing() => ui.invoke_action("pause".into()),
                        "pause" if ui.get_playing() => ui.invoke_action("pause".into()),
                        "previous" | "next" => ui.invoke_action(operation.into()),
                        "seek" => {
                            if let Ok(ms) = value.parse::<u64>() {
                                ui.invoke_seek(ms as f32 / 1000.);
                            }
                        }
                        _ => {}
                    }
                }
                let state = (
                    ui.get_playing(),
                    ui.get_now_title(),
                    ui.get_now_artist(),
                    ui.get_duration() as u64,
                    ui.get_position() as u64 / 10,
                );
                if last_android_state.as_ref() != Some(&state) {
                    let _ = android::playback(
                        state.0,
                        state.1.as_str(),
                        state.2.as_str(),
                        ui.get_position(),
                        ui.get_duration(),
                    );
                    last_android_state = Some(state);
                }
            }
            let mut s = st.borrow_mut();
            s.sync_video_page(&ui, &job, &pc);
            for update in cloud_updates.try_iter() {
                cloud_upload::present(&ui, update);
            }
            let normalization = s.normalization();
            if normalization != last_normalization {
                let _ = pc.send(Command::Normalize(normalization.clone()));
                last_normalization = normalization;
            }
            while let Ok(result) = catalog_rx.try_recv() {
                match result {
                    Ok(catalog::Fetched::List(entries)) => {
                        ui.set_catalog_status(format!("{} 个可用插件", entries.len()).into());
                        s.catalog = entries;
                        #[cfg(feature = "ui-smoke")]
                        if let Ok(id) = std::env::var("MUSIC_API_CAPTURE_CATALOG_ID")
                            && let Some(i) = s.catalog.iter().position(|e| e.id == id)
                        {
                            let window = ui.as_weak();
                            slint::Timer::single_shot(Duration::ZERO, move || {
                                if let Some(ui) = window.upgrade() {
                                    ui.invoke_catalog_action(i as i32);
                                }
                            });
                        }
                        update_catalog_rows(&ui, &s);
                        ui.set_catalog_busy(false);
                    }
                    Ok(catalog::Fetched::Package(file)) => {
                        send(
                            &job,
                            &genr,
                            "local",
                            "install",
                            json!({"path":file.path(),"online":true}),
                        );
                        catalog_file = Some(file);
                    }
                    Err(error) => {
                        ui.set_catalog_status(format!("读取失败 · {error}").into());
                        ui.set_catalog_busy(false);
                    }
                }
            }
            while let Ok(reply) = out_rx.try_recv() {
                if matches!(reply.op.as_str(), "trackMenu" | "menuAction") {
                    s.video_menu.finish(&ui, reply);
                    continue;
                }
                if reply.op == "resolve" && reply.args["inline"].is_u64() {
                    s.finish_video_page(&ui, reply, &pc, settings.get());
                    continue;
                }
                if reply.op.starts_with("import-") {
                    s.finish_import_reply(&ui, &job, &genr, reply);
                    continue;
                }
                if reply.op == "heartbeat" {
                    s.finish_heartbeat(
                        &ui,
                        reply,
                        &job,
                        &pc,
                        &cover_tx,
                        genr.load(Ordering::Relaxed),
                    );
                    continue;
                }
                if reply.op == "install" && reply.args["online"] == true {
                    drop(catalog_file.take());
                    ui.set_catalog_busy(false);
                    ui.set_catalog_status(
                        match &reply.value {
                            Ok(m) => format!(
                                "{} 已导入，可在插件列表查看启用状态",
                                m["name"].as_str().unwrap_or("插件")
                            ),
                            Err(e) => format!("导入失败 · {e}"),
                        }
                        .into(),
                    );
                }
                if reply.op == "download" {
                    let key =
                        serde_json::from_value::<ResourceKey>(reply.args["track"]["key"].clone());
                    if let Ok(key) = key {
                        let title = reply.args["track"]["title"].as_str().unwrap_or_default();
                        let error = match reply.value {
                            Ok(Value::String(_)) => None,
                            Err(e) => Some(e),
                            _ => continue,
                        };
                        let message = match &error {
                            Some(e) => format!("《{title}》下载失败：{e}"),
                            None => format!("《{title}》已在本地音乐库"),
                        };
                        if s.downloads.finish(&key, error) {
                            ui.set_download_notice(message.as_str().into());
                            ui.invoke_notify_row(message.into());
                            s.schedule_downloads(&ui, &job, &genr);
                            if s.online.is_none()
                                && s.page_source == "local"
                                && matches!(s.last.op.as_str(), "library" | "search")
                            {
                                send(&job, &genr, "local", &s.last.op, s.last.args.clone());
                            }
                        }
                    }
                    continue;
                }
                if reply.op == "like" {
                    s.finish_like(&ui, reply, &job, &genr);
                    continue;
                }
                if reply.op == "isLiked" {
                    if reply.generation == favorites::TRACK_SCOPE
                        || reply.generation == genr.load(Ordering::Relaxed)
                    {
                        s.finish_like_query(&ui, reply);
                    }
                    continue;
                }
                let login_reply = matches!(reply.op.as_str(), "loginStart" | "loginPoll");
                if login_reply {
                    if s.login_started.is_none()
                        || reply.source != s.source
                        || reply.args["attempt"].as_u64() != Some(s.login_attempt)
                    {
                        continue;
                    }
                    s.login_inflight = false;
                } else if reply.op == "account" {
                    // Changing pages must not cancel the current source's account.
                    if !s.accepts_account(&reply.source, reply.generation) {
                        continue;
                    }
                } else if (["resolve", "lyrics"].contains(&reply.op.as_str())
                    && reply.generation != s.play_generation)
                    || (!["resolve", "lyrics"].contains(&reply.op.as_str())
                        && reply.generation != genr.load(Ordering::Relaxed))
                        && ![
                            "plugins",
                            "signOut",
                            "install",
                            "toggle",
                            "remove",
                            "scan",
                            "createPlaylist",
                            "local-playlists",
                            "openPlaylistFolder",
                            "openTrackFolder",
                        ]
                        .contains(&reply.op.as_str())
                {
                    continue;
                }
                if matches!(reply.op.as_str(), "addToPlaylist" | "removeFromPlaylist") {
                    s.finish_playlist_edit(&ui, reply);
                    continue;
                }
                if matches!(reply.op.as_str(), "openPlaylistFolder" | "openTrackFolder") {
                    if let Err(e) = reply.value {
                        ui.invoke_notify_row(format!("打开文件夹失败 · {e}").into());
                    }
                    continue;
                }
                if reply.op == "createPlaylist" && reply.args.get("track").is_some() {
                    let message = match reply.value {
                        Ok(_) => {
                            send(&job, &genr, "local", "local-playlists", json!({}));
                            if s.page_source == "local" && (s.last.op == "playlists"
                                || (s.last.op == "search" && s.last.args["kind"] == "playlist")) {
                                let mut args = s.last.args.clone();
                                args["offset"] = json!(0);
                                send(&job, &genr, "local", &s.last.op, args);
                            }
                            let title = reply.args["title"].as_str().unwrap_or_default();
                            let name = reply.args["name"].as_str().unwrap_or_default();
                            format!("《{title}》已加入新歌单「{name}」")
                        }
                        Err(e) => format!("创建歌单并加入歌曲失败 · {e}"),
                    };
                    ui.invoke_notify_row(message.into());
                    continue;
                }
                if reply.op == "saveAlbum" {
                    let message = match reply.value {
                        Ok(_) if reply.args["on"] == true => "已收藏专辑".to_owned(),
                        Ok(_) => "已取消收藏专辑".to_owned(),
                        Err(e) => format!("更新专辑收藏失败 · {e}"),
                    };
                    ui.invoke_notify_row(message.into());
                    continue;
                }
                if reply.op == "search" && reply.source != "local" && s.online.is_some() {
                    let result = reply
                        .value
                        .and_then(|v| serde_json::from_value::<Page>(v).map_err(|e| e.to_string()))
                        .map(|mut page| {
                            prepare_items(
                                &mut page.items,
                                &s.plugins,
                                &reply.source,
                                &cover_tx,
                                reply.generation,
                            );
                            s.request_likes(&job, &genr, &page.items);
                            page
                        });
                    s.online.as_mut().unwrap().accept(
                        &reply.source,
                        reply.args["offset"].as_u64().unwrap_or(0),
                        result,
                    );
                    s.show_search(&ui);
                    #[cfg(feature = "ui-smoke")]
                    eprintln!(
                        "Search result: source={}, visible={}, pending={}",
                        reply.source,
                        s.items.len(),
                        s.online.as_ref().unwrap().pending(false)
                    );
                    continue;
                }
                if reply.op == "persist-downloads" {
                    if let Err(error) = reply.value {
                        let message = format!("下载队列保存失败 · {error}");
                        ui.set_download_notice(message.as_str().into());
                        ui.invoke_notify_row(message.into());
                    }
                    continue;
                }
                if reply.op == "persist" {
                    continue;
                }
                let background = matches!(
                    reply.op.as_str(),
                    "scan" | "local-playlists" | "account" | "settings" | "suggest"
                ) && !ui.get_show_settings()
                    && !ui.get_show_login();
                if background
                    && reply.value.is_err()
                    && matches!(reply.op.as_str(), "account" | "settings" | "suggest")
                {
                    continue;
                }
                if !background
                    && s.online
                        .as_ref()
                        .is_none_or(|search| search.pending(false) == 0 || !s.items.is_empty())
                {
                    ui.set_busy(false);
                }
                match reply.value {
                    Err(e) if reply.op == "resolve" => {
                        s.track_failed(&ui, &job, &pc, reply.generation, &e);
                    }
                    Err(e) => {
                        ui.set_has_error(true);
                        ui.set_status(e.clone().into());
                        if login_reply {
                            s.login_started = None;
                            s.login_key.clear();
                            login::clear(&ui);
                        }
                        if ui.get_show_login() {
                            ui.set_login_message(e.into());
                        }
                    }
                    Ok(v) => match reply.op.as_str() {
                        "resolve" => {
                            ui.set_has_error(false);
                            if let Some(url) = v["url"].as_str().filter(|url| !url.is_empty()) {
                                let _ = pc.send(Command::Normalize(s.normalization()));
                                let open = Command::Open {
                                    generation: s.play_generation,
                                    start: s.playback_start(),
                                    gains: music_player::Gains::from_stream(&v),
                                    url: url.into(),
                                    referrer: v["referrer"].as_str().map(str::to_owned),
                                    video: (reply.args["video"] == true).then(|| Video {
                                        audio_url: v["audioUrl"].as_str().map(str::to_owned),
                                        title: ui.get_now_title().to_string(),
                                        speed: settings.get().video_speed,
                                        preferred_height: settings.get().video_height,
                                        qualities: serde_json::from_value(v["qualities"].clone())
                                            .unwrap_or_default(),
                                    }),
                                };
                                if pc.send(open).is_err() {
                                    s.engine_failed(&ui, ENGINE_UNAVAILABLE);
                                    continue;
                                }
                                s.stream_started(
                                    &ui,
                                    ResourceKey {
                                        source: reply.source.clone(),
                                        id: reply.args["id"].as_str().unwrap_or_default().into(),
                                    },
                                );
                                let _ = job.send(Job {
                                    source: reply.source,
                                    request: Request::new("lyrics", json!({"id":reply.args["id"]})),
                                    generation: reply.generation,
                                });
                            } else {
                                s.track_failed(
                                    &ui,
                                    &job,
                                    &pc,
                                    reply.generation,
                                    "音乐源未返回播放地址",
                                );
                            }
                        }
                        "lyrics" => {
                            s.lyrics.load(&ui, v["lrc"].as_str().unwrap_or(""), v["translation"].as_str().unwrap_or(""));
                        }
                        "suggest" => {
                            if reply.source == s.source
                                && reply.args["query"].as_str() == Some(s.suggest_query.as_str())
                            {
                                ui.set_suggestions(ModelRc::new(VecModel::from(
                                    v.as_array()
                                        .into_iter()
                                        .flatten()
                                        .take(5)
                                        .filter_map(|v| v.as_str().map(Into::into))
                                        .collect::<Vec<_>>(),
                                )));
                            }
                        }
                        "account" => {
                            ui.set_account_name(v["name"].as_str().unwrap_or("登录").into());
                            s.account_avatar = None;
                            ui.set_account_avatar(slint::Image::default());
                            if let Some(url) = v["imageUrl"].as_str()
                                && let Some((manifest, _)) = s.plugins.iter().find(|(m, on)| *on && m.id == reply.source)
                                && music_plugin_host::media_allowed(url, &manifest.media)
                            {
                                let key = ResourceKey { source: reply.source.clone(), id: url.to_owned() };
                                let request = covers::Cover {
                                    key: covers::CoverKey::Account(key.clone()), url: url.to_owned(),
                                    domains: manifest.media.clone(), generation: reply.generation,
                                };
                                if cover_tx.try_send(request).is_ok() { s.account_avatar = Some(key); }
                            }
                        }
                        "signOut" => {
                            if reply.source == "netease" {
                                s.stop_heartbeat(&ui);
                                ui.set_heartbeat_playlist_id("".into());
                            }
                            s.forget_source_likes(&reply.source);
                            s.request_current_like(&ui, &job);
                            if s.last.op == "liked" && s.page_source == reply.source {
                                s.items.clear();
                                s.update_rows(&ui);
                                ui.set_more(false);
                                ui.set_status("请登录后查看喜欢的歌曲".into());
                            } else {
                                s.refresh_hearts(&ui);
                            }
                        }
                        "settings" => {
                            if reply.source == s.source {
                                ui.set_quality_index(
                                    ["follow", "standard", "high", "lossless", "hires"]
                                        .iter()
                                        .position(|q| Some(*q) == v.as_str())
                                        .unwrap_or(0) as i32,
                                );
                            }
                        }
                        "loginStart" => {
                            if s.login_started.is_some() {
                                s.login_key = v["key"].as_str().unwrap_or("").into();
                                s.show_login_code(&ui, v["qr"].as_str().unwrap_or(""));
                                ui.set_login_message(
                                    v["message"]
                                        .as_str()
                                        .unwrap_or("请使用音乐源官方 App 扫码")
                                        .into(),
                                );
                            }
                        }
                        "loginPoll" => {
                            if s.login_started.is_some() {
                                if v["status"] == "waiting" || v["qr"].is_string() {
                                    s.show_login_code(&ui, v["qr"].as_str().unwrap_or(""));
                                }
                                if let Some(message) = v["message"].as_str() {
                                    ui.set_login_message(message.into());
                                }
                                match v["status"].as_str() {
                                    Some("expired") => {
                                        login::clear(&ui);
                                        s.login_key.clear();
                                        s.login_inflight = true;
                                        send(
                                            &job,
                                            &genr,
                                            &s.source,
                                            "loginStart",
                                            json!({"attempt":s.login_attempt,"method":s.login_method}),
                                        )
                                    }
                                    Some("scanned") => {
                                        ui.set_login_message("已扫码，请在手机确认".into())
                                    }
                                    Some("success") => {
                                        s.forget_source_likes(&reply.source);
                                        s.request_current_like(&ui, &job);
                                        s.login_started = None;
                                        s.login_key.clear();
                                        login::clear(&ui);
                                        ui.set_show_login(false);
                                        send(&job, &genr, &s.source, "account", json!({}));
                                        if ui.get_video_feed() && matches!(s.last.op.as_str(), "home" | "browse") {
                                            s.navigate(&ui, &job, &genr, ui.get_nav_index());
                                        } else if s.last.op == "liked" {
                                            send(&job, &genr, &s.source, "liked", json!({}));
                                        } else {
                                            s.request_likes(&job, &genr, &s.items);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        "plugins" => {
                            let old_source = s.source.clone();
                            let old_feed = ui.get_video_feed();
                            s.plugins = serde_json::from_value(v).unwrap_or_default();
                            if !has_capability(&s.plugins, "netease", "heartbeat") {
                                s.stop_heartbeat(&ui);
                                ui.set_heartbeat_playlist_id("".into());
                            }
                            update_plugins(&ui, &mut s);
                            s.refresh_import_sources(&ui);
                            s.request_current_like(&ui, &job);
                            refresh_queue(&ui, &s);
                            s.update_rows(&ui);
                            if ui.get_local_playlist() {
                                send(&job, &genr, "local", &s.last.op, s.last.args.clone());
                            }
                            if s.online.is_some() && s.last.op == "search" && s.source == old_source
                            {
                                genr.fetch_add(1, Ordering::Relaxed);
                                s.clear_page(&ui);
                                s.last.args["offset"] = json!(0);
                                if s.source == "local" || !s.begin_online(&ui, &job, &genr) {
                                    send(&job, &genr, &s.source, "search", s.last.args.clone());
                                }
                            }
                            if s.source != old_source || !s.sources.contains(&s.page_source)
                                || old_feed != video_feed(&s) {
                                let source = s.source.clone();
                                s.open_source(&ui, &job, &genr, &source, None);
                            }
                        }
                        "install" | "toggle" | "remove" => {
                            send(&job, &genr, "local", "plugins", json!({}));
                            ui.set_status("插件已更新".into());
                        }
                        "scan" => {
                            if ui.get_show_settings() {
                                ui.set_status(if v.as_array().is_some_and(|v| v.is_empty()) {
                                    "扫描完成".into()
                                } else {
                                    v.to_string().into()
                                });
                            }
                            if s.online.is_none()
                                && s.page_source == "local"
                                && matches!(s.last.op.as_str(), "library" | "search" | "liked")
                            {
                                send(&job, &genr, "local", &s.last.op, s.last.args.clone());
                            }
                        }
                        "local-playlists" => {
                            if let Ok(p) = serde_json::from_value::<Page>(v) {
                                let selected = ui.get_playlist_index().checked_sub(1)
                                    .and_then(|i| s.playlists.get(i as usize))
                                    .map(|playlist| playlist.key.clone());
                                s.playlists = p.items;
                                ui.set_playlist_names(ModelRc::new(VecModel::from(
                                    std::iter::once("加入播放队列".into())
                                        .chain(s.playlists.iter().map(|p| p.title.clone().into()))
                                        .collect::<Vec<_>>(),
                                )));
                                ui.set_playlist_index(selected.as_ref().and_then(|key| s.playlists.iter()
                                    .position(|p| &p.key == key)).map_or(0, |i| i as i32 + 1));
                            }
                        }
                        "createPlaylist" => {
                            send(&job, &genr, "local", "local-playlists", json!({}));
                            send(&job, &genr, "local", "playlists", json!({}));
                        }
                        _ => {
                            let mut links: Vec<Navigation> =
                                serde_json::from_value(v["links"].clone()).unwrap_or_default();
                            links.retain(|n| n.op == "browse");
                            let tabs: Vec<Navigation> =
                                serde_json::from_value(v["tabs"].clone()).unwrap_or_default();
                            let heartbeat_id = v["heartbeatPlaylistId"].clone();
                            if let Ok(mut page) = serde_json::from_value::<Page>(v) {
                                if reply.source != s.page_source
                                    || (page.offset > 0
                                        && s.last.op == reply.op
                                        && s.last.args["offset"].as_u64() == Some(page.offset))
                                {
                                    continue;
                                }
                                s.last = Request::new(&reply.op, reply.args.clone());
                                ui.set_heartbeat_playlist_id(
                                    if has_capability(&s.plugins, &reply.source, "heartbeat") {
                                        heartbeat::playlist_id(
                                            &reply.source,
                                            &s.last,
                                            &heartbeat_id,
                                        )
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
                                    && reply.args["query"]
                                        .as_str()
                                        .is_some_and(|q| !q.trim().is_empty());
                                if local_miss && s.begin_online(&ui, &job, &genr) {
                                    continue;
                                }
                                ui.set_search_page(reply.op == "search");
                                ui.set_can_download(has_capability(
                                    &s.plugins,
                                    &reply.source,
                                    "download",
                                ));
                                ui.set_page_account_actions(
                                    s.plugins
                                        .iter()
                                        .find(|(m, _)| m.id == reply.source)
                                        .is_none_or(|(m, _)| m.supports_likes()),
                                );
                                if ui.get_video_feed() && reply.op == "browse" {
                                    s.page_tabs = tabs.into_iter().filter(|n| n.op == "browse").collect();
                                }
                                show_page_navigation(&ui, &mut s, links);
                                ui.set_album_detail(reply.op == "album" && reply.source != "local");
                                ui.set_home_page(reply.op == "home");
                                ui.set_local_playlist_kind(
                                    match (reply.source.as_str(), reply.op.as_str()) {
                                        ("local", "playlist") => LocalPlaylistKind::Custom,
                                        ("local", "liked") => LocalPlaylistKind::Favorites,
                                        _ => LocalPlaylistKind::None,
                                    },
                                );
                                ui.set_remote_playlist(
                                    reply.op == "playlist" && reply.source != "local",
                                );
                                ui.set_cards(
                                    !page.items.is_empty()
                                        && page.items.iter().all(|i| i.kind != "track"),
                                );
                                prepare_items(
                                    &mut page.items,
                                    &s.plugins,
                                    &reply.source,
                                    &cover_tx,
                                    reply.generation,
                                );
                                ui.set_heading(page.title.into());
                                if reply.op == "liked" {
                                    s.likes.extend(
                                        page.items
                                            .iter()
                                            .filter(|t| t.kind == "track")
                                            .map(|t| (favorites::FavoriteKey::of(t), true)),
                                    );
                                    ui.set_current_favorite(s.current_favorite());
                                } else {
                                    s.request_likes(&job, &genr, &page.items);
                                }
                                s.next_offset = page
                                    .offset
                                    .saturating_add(if reply.source == "local" { 100 } else { 50 });
                                ui.set_has_error(false);
                                ui.set_more(page.more);
                                if ui.get_local_playlist() {
                                    s.local_playlist.tracks = page.items;
                                    s.refresh_local_playlist(&ui);
                                    continue;
                                }
                                if page.offset > 0 {
                                    s.items.extend(page.items);
                                } else {
                                    s.items = page.items;
                                }
                                s.update_rows(&ui);
                                if let Some(id) = s.resume_heartbeat.take()
                                    && id == ui.get_heartbeat_playlist_id().as_str()
                                {
                                    s.start_heartbeat(&ui, &job, &pc, None);
                                }
                                let status = if local_miss {
                                    "本地未找到匹配内容，可在设置中安装并启用在线音乐源".to_owned()
                                } else {
                                    format!("{} 项", s.items.len())
                                };
                                ui.set_status(status.into());
                            } else {
                                ui.set_status("操作完成".into());
                            }
                        }
                    },
                }
            }
            while let Ok(progress) = progress_rx.try_recv() {
                #[cfg(feature = "ui-smoke")]
                if progress.bytes > 0
                    && s.downloads.index(&progress.key).is_some_and(|i| {
                        matches!(
                            s.downloads.0[i].phase,
                            download::Phase::Active { bytes: 0, .. }
                        )
                    })
                {
                    eprintln!(
                        "Download progress: source={}, bytes={}, total={:?}",
                        progress.key.source, progress.bytes, progress.total
                    );
                }
                s.show_progress(&ui, progress);
            }
            #[cfg(feature = "ui-smoke")]
            if capture_download && s.online.as_ref().is_some_and(|q| q.pending(false) == 0) {
                capture_download = false;
                let count = std::env::var("MUSIC_API_CAPTURE_COUNT")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1);
                let indices: Vec<_> = s
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        t.kind == "track"
                            && t.downloadable != Some(false)
                            && has_capability(&s.plugins, &t.key.source, "download")
                    })
                    .take(count)
                    .map(|(i, _)| i as i32)
                    .collect();
                let window = ui.as_weak();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = window.upgrade() {
                        for i in indices {
                            ui.invoke_row_action(i, "download".into());
                            if ui.get_show_download_quality() {
                                ui.invoke_download_quality_chosen(0);
                            }
                        }
                    }
                });
            }
            let mut queue_covers_changed = false;
            while let Ok((key, path, g)) = cover_rx.try_recv() {
                let key = match key {
                    covers::CoverKey::Item(key) => key,
                    covers::CoverKey::Account(key) => {
                        if s.account_avatar.as_ref() == Some(&key) && key.source == s.source {
                            ui.set_account_avatar(image_path(&path));
                        }
                        continue;
                    }
                };
                for item in &mut s.queue.items {
                    if item.key == key {
                        item.cover = path.clone();
                        queue_covers_changed = true;
                    }
                }
                if s.queue
                    .index
                    .and_then(|i| s.queue.items.get(i))
                    .is_some_and(|t| t.key == key)
                {
                    ui.set_now_cover(image_path(&path));
                }
                if g == genr.load(Ordering::Relaxed) {
                    if let Some(search) = &mut s.online {
                        for item in &mut search.items {
                            if item.key == key {
                                item.cover = path.clone();
                            }
                        }
                    }
                    for item in &mut s.local_playlist.tracks {
                        if item.key == key {
                            item.cover = path.clone();
                        }
                    }
                    for (i, item) in s.items.iter_mut().enumerate() {
                        if item.key == key {
                            item.cover = path.clone();
                            let model = ui.get_rows();
                            if let Some(mut row) = model.row_data(i) {
                                row.cover = image_path(&path);
                                model.set_row_data(i, row);
                            }
                        }
                    }
                }
            }
            if queue_covers_changed {
                refresh_queue(&ui, &s);
            }
            while let Ok(e) = live_player.events.try_recv() {
                match e {
                    PlayerEvent::Ready => {}
                    PlayerEvent::InlineError(ticket, e) => s.video_page.error(&ui, ticket, e),
                    PlayerEvent::Outputs(devices) => sound.borrow_mut().outputs(&ui, &pc, devices),
                    PlayerEvent::AudioError(e) => ui.invoke_notify_row(e.into()),
                    PlayerEvent::TrackFailed(generation, e) => {
                        s.track_failed(&ui, &job, &pc, generation, &e);
                    }
                    PlayerEvent::VideoControl(control) => {
                        PlaybackSettings::apply_video_control(&settings, &ui, control)
                    }
                    PlayerEvent::Error(e) => s.engine_failed(&ui, &e),
                    PlayerEvent::Position(clock) => {
                        if !s.record_clock(clock) {
                            continue;
                        }
                        let p = clock.start.position;
                        ui.set_playing(s.playing);
                        resume::set_timeline(&ui, p, clock.duration);
                        s.lyrics.update(&ui, p, clock.duration);
                    }
                    PlayerEvent::Ended(generation)
                        if generation == s.play_generation && s.loaded.is_some() =>
                    {
                        s.playback_ended(&ui, &job, &pc)
                    }
                    PlayerEvent::Ended(_) => {}
                }
            }
            if s.login_started
                .is_some_and(|t| t.elapsed() > Duration::from_secs(480))
            {
                s.login_started = None;
                s.login_key.clear();
                login::clear(&ui);
                ui.set_login_message("登录已超时，请关闭后重试".into());
                send(&job, &genr, &s.source, "loginCancel", json!({}));
            }
            if s.login_started.is_some()
                && !s.login_inflight
                && !s.login_key.is_empty()
                && s.last_poll
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(2))
            {
                s.login_inflight = true;
                s.last_poll = Some(Instant::now());
                send(
                    &job,
                    &genr,
                    &s.source,
                    "loginPoll",
                    json!({"key":s.login_key,"attempt":s.login_attempt}),
                );
            }
            if settings.get() != last_written.get()
                && let Ok(db) = library.try_lock()
            {
                let _ = settings.get().save_changes(&db, &last_written);
            }
            if saved.elapsed() > Duration::from_secs(3) {
                saved = Instant::now();
                let location = json!(navigation::Location::capture(&ui, &s));
                if let Ok(db) = library.try_lock() {
                    if location != last_location
                        && db.set(navigation::KEY, location.clone()).is_ok()
                    {
                        last_location = location;
                    }
                    let point = json!(s.resume);
                    if point != last_resume && db.set(resume::KEY, point.clone()).is_ok() {
                        last_resume = point;
                    }
                }
                send(
                    &job,
                    &genr,
                    "local",
                    "persist",
                    json!({"queue":s.saved_queue(),"dark":ui.get_dark()}),
                );
            }
        },
    );
    send(&tx, &generation, "local", "local-playlists", json!({}));
    send(&tx, &generation, "local", "scan", json!({}));
    #[cfg(feature = "ui-smoke")]
    let capture_timer = slint::Timer::default();
    #[cfg(feature = "ui-smoke")]
    {
        if let Ok(source) = std::env::var("MUSIC_API_CAPTURE_SOURCE") {
            let index = state.borrow().sources.iter().position(|id| id == &source);
            if let Some(index) = index {
                ui.set_source_index(index as i32);
                ui.invoke_select_source(index as i32);
            }
        }
        if let Some(path) = std::env::var_os("MUSIC_API_CAPTURE") {
            ui.set_guest_only(std::env::var_os("MUSIC_API_CAPTURE_GUEST").is_some());
            ui.set_show_downloads(
                std::env::var("MUSIC_API_CAPTURE_SCREEN").as_deref() == Ok("downloads"),
            );
            match std::env::var("MUSIC_API_CAPTURE_THEME").as_deref() {
                Ok("light") => ui.set_dark(false),
                Ok("dark") => ui.set_dark(true),
                _ => {}
            }
            if std::env::var("MUSIC_API_CAPTURE_SCREEN").as_deref() == Ok("catalog") {
                ui.set_show_settings(true);
                ui.set_show_catalog(true);
                ui.invoke_catalog_action(-1);
            }
            if std::env::var("MUSIC_API_CAPTURE_SCREEN").as_deref() == Ok("settings") {
                ui.set_show_settings(true);
                if let Ok(source) = std::env::var("MUSIC_API_CAPTURE_TOGGLE") {
                    let index = state
                        .borrow()
                        .plugins
                        .iter()
                        .position(|(m, _)| m.id == source);
                    if let Some(index) = index {
                        ui.invoke_plugin_action(index as i32, "toggle".into());
                    }
                }
            }
            let window = ui.as_weak();
            if let Some(index) = std::env::var("MUSIC_API_CAPTURE_LINK")
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
            {
                let link_window = ui.as_weak();
                slint::Timer::single_shot(Duration::from_secs(8), move || {
                    if let Some(ui) = link_window.upgrade() {
                        ui.invoke_page_link(index);
                    }
                });
            }
            if let Ok(title) = std::env::var("MUSIC_API_CAPTURE_TAB") {
                let tab_state = state.clone();
                let tab_window = ui.as_weak();
                slint::Timer::single_shot(Duration::from_secs(4), move || {
                    let index = tab_state
                        .borrow()
                        .page_tabs
                        .iter()
                        .position(|n| n.title == title);
                    if let (Some(ui), Some(index)) = (tab_window.upgrade(), index) {
                        ui.invoke_page_tab(index as i32);
                    }
                });
            }
            if let Ok(title) = std::env::var("MUSIC_API_CAPTURE_NAV") {
                let index = state.borrow().nav.iter().position(|n| n.title == title);
                let nav_window = ui.as_weak();
                slint::Timer::single_shot(Duration::from_secs(1), move || {
                    if let (Some(ui), Some(i)) = (nav_window.upgrade(), index) {
                        ui.invoke_navigate(i as i32);
                    }
                });
            }
            if let Ok(screen) = std::env::var("MUSIC_API_CAPTURE_SCREEN") {
                let screen_window = ui.as_weak();
                slint::Timer::single_shot(Duration::from_secs(9), move || {
                    if let Some(ui) = screen_window.upgrade() {
                        match screen.as_str() {
                            "lyrics" => ui.set_show_lyrics(true),
                            "queue" => ui.set_show_queue(true),
                            "login" => ui.invoke_action("login".into()),
                            _ => {}
                        }
                    }
                });
            }
            if let Ok(query) = std::env::var("MUSIC_API_CAPTURE_QUERY") {
                let search_window = ui.as_weak();
                slint::Timer::single_shot(Duration::from_secs(1), move || {
                    if let Some(ui) = search_window.upgrade() {
                        ui.invoke_search(query.into(), 0);
                    }
                });
            }
            if std::env::var_os("MUSIC_API_CAPTURE_PLAY").is_some() {
                let play_window = ui.as_weak();
                let watch = std::env::var("MUSIC_API_CAPTURE_SCREEN").as_deref() == Ok("watch");
                slint::Timer::single_shot(Duration::from_secs(6), move || {
                    if let Some(ui) = play_window.upgrade() {
                        ui.invoke_set_player_volume(if watch { 0.0 } else { 5.0 });
                        ui.invoke_row_action(0, if watch { "watch" } else { "open" }.into());
                    }
                });
            }
            let retry_download = std::env::var_os("MUSIC_API_CAPTURE_RETRY").is_some();
            if retry_download {
                let queue_window = ui.as_weak();
                slint::Timer::single_shot(Duration::from_secs(1), move || {
                    if let Some(ui) = queue_window.upgrade() {
                        let queue = ui.get_downloads();
                        if let Some(i) = (0..queue.row_count())
                            .find(|&i| queue.row_data(i).is_some_and(|r| r.failed))
                        {
                            ui.invoke_download_action(i as i32, "retry".into());
                        }
                    }
                });
            }
            let wait_for_download =
                retry_download || std::env::var_os("MUSIC_API_CAPTURE_DOWNLOAD").is_some();
            let started = Instant::now();
            let interval = if wait_for_download {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(15)
            };
            capture_timer.start(slint::TimerMode::Repeated, interval, move || {
                if let Some(ui) = window.upgrade() {
                    if ui.get_show_catalog() && ui.get_catalog_busy() && started.elapsed() < Duration::from_secs(120) { return; }
                    if ui.get_show_catalog() { eprintln!("Online catalog: rows={}, status={}",ui.get_catalog_rows().row_count(),ui.get_catalog_status()); }
                    if ui.get_video_page() {
                        let size = ui.get_video_frame().size();
                        let options = ui.get_video_qualities();
                        let choice = options.row_data(ui.get_video_quality_index() as usize).unwrap_or_default();
                        eprintln!("Video page: {}x{}, quality={}, options={}, error={}", size.width, size.height, choice, options.row_count(), ui.get_video_error());
                    }
                    if wait_for_download && !ui.get_has_error() && started.elapsed() < Duration::from_secs(120) &&
                        (ui.get_download_notice().is_empty() || ui.get_download_pending() > 0) { return; }
                    eprintln!(
                        "UI state: heading={}, tab={}, title={}, position={}, duration={}, playing={}, rows={}, status={}, download={}",
                        ui.get_heading(),
                        ui.get_page_tab_index(),
                        ui.get_now_title(),
                        ui.get_position(),
                        ui.get_duration(),
                        ui.get_playing(),
                        ui.get_rows().row_count(),
                        ui.get_status(),
                        ui.get_download_notice()
                    );
                    for i in 0..ui.get_downloads().row_count() {
                        if let Some(entry)=ui.get_downloads().row_data(i) { eprintln!("Download task: {} | {}",entry.title,entry.status); }
                    }
                    match ui.window().take_snapshot() {
                        Ok(pixels) => {
                            let result = image::save_buffer(
                                Path::new(&path),
                                pixels.as_bytes(),
                                pixels.width(),
                                pixels.height(),
                                image::ColorType::Rgba8,
                            );
                            eprintln!("Renderer snapshot: {result:?}");
                        }
                        Err(e) => eprintln!("Renderer snapshot failed: {e}"),
                    }
                }
                let _ = slint::quit_event_loop();
            });
        }
    }
    ui.run()?;
    cloud_stop.store(true, Ordering::Release);
    cancel.store(true, Ordering::Relaxed);
    let mut s = state.borrow_mut();
    let shutdown_db = Library::open(&root)?;
    let clock = if !s.previewing && s.loaded.is_some() {
        player.clock()
    } else {
        None
    };
    for event in player.events.try_iter() {
        match event {
            PlayerEvent::VideoControl(control) => {
                PlaybackSettings::apply_video_control(&preferences, &ui, control)
            }
            PlayerEvent::Position(clock) => {
                s.record_clock(clock);
            }
            PlayerEvent::Ended(generation) if generation == s.play_generation && !s.previewing => {
                s.resume = None;
                s.loaded = None;
            }
            _ => {}
        }
    }
    if let Some(clock) = clock {
        s.record_clock(clock);
    }
    shutdown_db.set(resume::KEY, json!(s.resume))?;
    preferences
        .get()
        .save_changes(&shutdown_db, &saved_preferences)?;
    shutdown_db.set(
        navigation::KEY,
        json!(navigation::Location::capture(&ui, &s)),
    )?;
    shutdown_db.set("queue", json!(s.saved_queue()))?;
    shutdown_db.set("download-queue", s.downloads.snapshot())?;
    send(
        &tx,
        &generation,
        "local",
        "persist-downloads",
        s.downloads.snapshot(),
    );
    shutdown_db.set("dark", json!(ui.get_dark()))?;
    send(
        &tx,
        &generation,
        "local",
        "persist",
        json!({"queue":s.saved_queue(),"dark":ui.get_dark()}),
    );
    let _ = ptx.send(Command::Quit);
    Ok(())
}
fn update_catalog_rows(ui: &AppWindow, s: &UiState) {
    ui.set_catalog_rows(ModelRc::new(VecModel::from(
        s.catalog
            .iter()
            .map(|entry| {
                let installed = s.plugins.iter().find(|(m, _)| m.id == entry.id);
                let same = installed.is_some_and(|(m, _)| m.version == entry.version);
                CatalogRow {
                    title: format!("{}  {}", entry.name, entry.version).into(),
                    description: entry.description.as_str().into(),
                    permissions: format!(
                        "API · {}   媒体 · {}",
                        entry.network.join(", "),
                        entry.media.join(", ")
                    )
                    .into(),
                    action_label: if same {
                        "已安装"
                    } else if installed.is_some() {
                        "更新"
                    } else {
                        "安装"
                    }
                    .into(),
                    can_install: !same,
                }
            })
            .collect::<Vec<_>>(),
    )));
}
fn update_plugins(ui: &AppWindow, s: &mut UiState) {
    update_catalog_rows(ui, s);
    let mut names = vec!["本地音乐".into()];
    s.sources = vec!["local".into()];
    for (m, on) in &s.plugins {
        if *on {
            s.sources.push(m.id.clone());
            names.push(m.name.clone().into());
        }
    }
    ui.set_sources(ModelRc::new(VecModel::from(names)));
    ui.set_plugin_rows(ModelRc::new(VecModel::from(
        s.plugins
            .iter()
            .map(|(m, enabled)| PluginRow {
                name: format!("{}  {}", m.name, m.version).into(),
                permissions: format!(
                    "API · {}\n媒体 · {}",
                    m.network.join(", "),
                    if m.media.is_empty() {
                        "HTTPS 媒体地址".into()
                    } else {
                        m.media.join(", ")
                    }
                )
                .into(),
                enabled: *enabled,
            })
            .collect::<Vec<_>>(),
    )));
    if let Some(index) = s.sources.iter().position(|id| id == &s.source) {
        ui.set_source_index(index as i32);
    } else {
        s.source = "local".into();
        s.nav = local_nav();
        ui.set_source_index(0);
        ui.set_has_quality_setting(false);
        show_nav(ui, s);
    }
}
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    slint::android::init(app.clone()).unwrap();
    android::ACTIVITY.set(Some(app.clone()));
    if let Some(path) = app.internal_data_path() {
        let cache = android::cache_dir().unwrap_or_else(|_| path.join("tmp"));
        if std::fs::create_dir_all(&cache).is_ok() {
            let _ = tempfile::env::override_temp_dir(&cache);
        }
        match android::storage_key() {
            Ok(key) => music_plugin_host::Storage::set_android_key(key),
            Err(error) => eprintln!("Android Keystore: {error}"),
        }
        if let Err(error) = run_at(path) {
            eprintln!("Music Player: {error}");
        }
    }
    android::ACTIVITY.take();
}

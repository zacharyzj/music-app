use super::*;
use anyhow::Context;

#[derive(PartialEq)]
enum SourceFilter {
    All,
    Unavailable,
    Source(String),
}

#[derive(Default)]
pub(super) struct LocalPlaylist {
    pub tracks: Vec<Item>,
    filters: Vec<SourceFilter>,
}

impl LocalPlaylist {
    fn filter_at(&self, index: i32) -> &SourceFilter {
        self.filters
            .get(index as usize)
            .unwrap_or(&SourceFilter::All)
    }
}

pub(super) fn add_track(
    jobs: &mpsc::Sender<Job>,
    generation: &AtomicU64,
    playlist: &Item,
    track: &Item,
) {
    let mut args = track_args(track);
    args["id"] = json!(playlist.key.id);
    send(jobs, generation, "local", "addToPlaylist", args);
}

fn track_args(track: &Item) -> Value {
    let mut args = json!({"track":track.key.id,"source":track.key.source});
    if track.key.source != "local" {
        args["item"] = json!(track);
    }
    args
}

pub(super) fn install_context_actions(
    ui: &AppWindow,
    state: Rc<RefCell<UiState>>,
    jobs: mpsc::Sender<Job>,
    generation: Arc<AtomicU64>,
) {
    let pending_track = Rc::new(RefCell::new(None));
    let track = pending_track.clone();
    let weak = ui.as_weak();
    ui.on_row_playlist_create(move |row| {
        let item = state
            .borrow()
            .items
            .get(row as usize)
            .filter(|item| item.kind == "track")
            .cloned();
        if let (Some(ui), Some(item)) = (weak.upgrade(), item) {
            *track.borrow_mut() = Some(item);
            ui.set_show_playlist_create(true);
        }
    });
    let track = pending_track.clone();
    ui.on_cancel_playlist_create(move || {
        track.borrow_mut().take();
    });
    let job = jobs.clone();
    let genr = generation.clone();
    ui.on_playlist_create_and_add(move |name| {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(track) = pending_track.borrow_mut().take() else {
            return false;
        };
        let mut args = track_args(&track);
        args["name"] = json!(name);
        args["title"] = json!(track.title);
        send(&job, &genr, "local", "createPlaylist", args);
        true
    });
    ui.on_open_playlist_folder(move || {
        send(&jobs, &generation, "local", "openPlaylistFolder", json!({}))
    });
}

pub(super) fn open_folder(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    anyhow::ensure!(path.is_dir(), "文件夹不存在");
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null;
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

        // Indexed downloads use canonical paths. Explorer also accepts their ordinary forms.
        let shell_path = path.to_str().and_then(|s| {
            if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
                Some(PathBuf::from(format!(r"\\{unc}")))
            } else {
                s.strip_prefix(r"\\?\")
                    .filter(|p| p.as_bytes().get(1) == Some(&b':'))
                    .map(PathBuf::from)
            }
        });
        let path: Vec<_> = shell_path
            .as_deref()
            .unwrap_or(&path)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                windows_sys::w!("open"),
                path.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        anyhow::ensure!(result as isize > 32, "系统错误 {}", result as isize);
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        let command = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let status = std::process::Command::new(command).arg(path).status()?;
        anyhow::ensure!(status.success(), "系统错误 {status}");
    }
    #[cfg(target_os = "android")]
    return Err(anyhow::anyhow!("系统不支持打开文件夹"));
    #[cfg(not(target_os = "android"))]
    Ok(())
}

pub(super) fn track_folder(library: &Library, id: &str) -> Result<PathBuf> {
    let path = library.path(id).context("歌曲已从本地曲库移除")?;
    anyhow::ensure!(path.is_file(), "本地歌曲文件不存在");
    Ok(std::path::absolute(path)?
        .parent()
        .context("找不到歌曲所在文件夹")?
        .to_path_buf())
}

impl UiState {
    pub(super) fn source_name<'a>(&'a self, id: &'a str) -> &'a str {
        if id == "local" {
            return "本地音乐";
        }
        self.plugins
            .iter()
            .find(|(m, _)| m.id == id)
            .map_or(id, |(m, _)| &m.name)
    }

    pub(super) fn refresh_local_playlist(&mut self, ui: &AppWindow) {
        let selected = self
            .local_playlist
            .filter_at(ui.get_playlist_filter_index());
        let mut sources: Vec<_> = self
            .local_playlist
            .tracks
            .iter()
            .map(|t| t.key.source.as_str())
            .collect();
        sources.sort_unstable();
        sources.dedup();
        let mut filters = vec![SourceFilter::All, SourceFilter::Unavailable];
        filters.extend(
            sources
                .into_iter()
                .map(|id| SourceFilter::Source(id.to_owned())),
        );
        let index = filters.iter().position(|f| f == selected).unwrap_or(0);
        ui.set_playlist_filter_sources(playlist_import::labels(filters.iter().map(|filter| {
            match filter {
                SourceFilter::All => "全部来源",
                SourceFilter::Unavailable => "仅看无源",
                SourceFilter::Source(id) => self.source_name(id),
            }
            .to_owned()
        })));
        self.local_playlist.filters = filters;
        ui.set_playlist_filter_index(index as i32);
        self.filter_local_playlist(ui);
    }

    pub(super) fn filter_local_playlist(&mut self, ui: &AppWindow) {
        let query = ui.get_playlist_query().trim().to_lowercase();
        let filter = self
            .local_playlist
            .filter_at(ui.get_playlist_filter_index());
        self.items = self
            .local_playlist
            .tracks
            .iter()
            .filter(|t| match filter {
                SourceFilter::All => true,
                SourceFilter::Unavailable => !playable(t, &self.plugins),
                SourceFilter::Source(id) => &t.key.source == id,
            })
            .filter(|t| {
                if query.is_empty() {
                    return true;
                }
                let mut text = format!("{} {} {}", t.title, t.artist, t.album).to_lowercase();
                for alias in &t.search_aliases {
                    text.push(' ');
                    text.push_str(&alias.to_lowercase());
                }
                query.split_whitespace().all(|word| text.contains(word))
            })
            .cloned()
            .collect();
        ui.set_status(
            if filter != &SourceFilter::All || !query.is_empty() {
                format!(
                    "{} / {} 首歌曲",
                    self.items.len(),
                    self.local_playlist.tracks.len()
                )
            } else {
                format!("{} 首歌曲", self.items.len())
            }
            .into(),
        );
        self.update_rows(ui);
    }
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;

    #[test]
    fn adding_tracks_preserves_sources_and_does_not_duplicate_or_change_other_playlists()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Library::open(dir.path())?;
        let first = db.call(Request::new("createPlaylist", json!({"name":"原歌单"})))?;
        let second = db.call(Request::new("createPlaylist", json!({"name":"目标歌单"})))?;
        let playlist = Item {
            key: ResourceKey {
                source: "local".into(),
                id: second.as_str().unwrap().into(),
            },
            ..Default::default()
        };
        let (jobs, incoming) = mpsc::channel();
        let generation = AtomicU64::new(7);
        for source in ["qishui", "qqmusic", "netease", "local"] {
            let track = Item {
                key: ResourceKey {
                    source: source.into(),
                    id: "same-id".into(),
                },
                kind: "track".into(),
                title: format!("{source} 的歌曲"),
                artist: "歌手".into(),
                album: "专辑".into(),
                unavailable: source == "qqmusic",
                ..Default::default()
            };
            for expected_changed in [true, false] {
                add_track(&jobs, &generation, &playlist, &track);
                let job = incoming.try_recv()?;
                assert_eq!(job.source, "local");
                assert_eq!(job.generation, 7);
                assert_eq!(db.call(job.request)?, expected_changed);
            }
        }
        drop(db);
        let mut db = Library::open(dir.path())?;
        let saved: Page =
            serde_json::from_value(db.call(Request::new("playlist", json!({"id":second})))?)?;
        assert_eq!(
            saved
                .items
                .iter()
                .map(|t| t.key.source.as_str())
                .collect::<Vec<_>>(),
            ["qishui", "qqmusic", "netease", "local"]
        );
        for track in saved.items.iter().take(3) {
            assert_eq!(track.title, format!("{} 的歌曲", track.key.source));
            assert_eq!(track.artist, "歌手");
            assert_eq!(track.album, "专辑");
        }
        assert!(saved.items[1].unavailable);
        let untouched: Page =
            serde_json::from_value(db.call(Request::new("playlist", json!({"id":first})))?)?;
        assert!(untouched.items.is_empty());
        Ok(())
    }

    #[test]
    fn filters_the_whole_playlist_and_preserves_row_identity() -> Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        ui.set_local_playlist_kind(LocalPlaylistKind::Custom);
        let enabled = serde_json::from_value(
            json!({"id":"one","name":"第一来源","version":"1","abi":2,"capabilities":[],"network":[],"media":[]}),
        )?;
        let mut s = UiState::new(Queue::default(), Default::default(), vec![(enabled, true)]);
        let track = |source: &str, id: &str, title: &str, unavailable| Item {
            key: ResourceKey {
                source: source.into(),
                id: id.into(),
            },
            kind: "track".into(),
            title: title.into(),
            artist: "Singer".into(),
            album: "夜曲".into(),
            unavailable,
            ..Default::default()
        };
        s.local_playlist.tracks = vec![
            track("one", "7", "第一首", false),
            track("off", "7", "另一首", false),
            track("one", "8", "同曲", true),
        ];
        s.refresh_local_playlist(&ui);
        assert_eq!(
            ui.get_playlist_filter_sources().iter().collect::<Vec<_>>(),
            ["全部来源", "仅看无源", "off", "第一来源"]
        );
        let visible = || {
            ui.get_rows()
                .iter()
                .map(|row| row.resource)
                .collect::<Vec<_>>()
        };
        assert_eq!(visible(), ["one:7", "off:7", "one:8"]);
        ui.set_playlist_query("sInGeR 夜曲".into());
        ui.set_playlist_filter_index(1);
        s.filter_local_playlist(&ui);
        assert_eq!(visible(), ["off:7", "one:8"]);
        ui.set_playlist_filter_index(0);
        s.filter_local_playlist(&ui);
        assert_eq!(visible(), ["one:7", "off:7", "one:8"]);
        ui.set_playlist_filter_index(3);
        s.filter_local_playlist(&ui);
        assert_eq!(visible(), ["one:7", "one:8"]);
        ui.set_playlist_filter_index(1);
        ui.set_playlist_query("同曲".into());
        s.filter_local_playlist(&ui);
        assert_eq!(visible(), ["one:8"]);
        assert!(ui.get_rows().row_data(0).unwrap().disabled);
        let key = s.items[0].key.clone();
        s.remove_visible_track(&ui, &key);
        assert!(s.items.is_empty());
        assert_eq!(ui.get_playlist_filter_index(), 1);
        ui.set_playlist_filter_index(0);
        ui.set_playlist_query("第一首".into());
        s.filter_local_playlist(&ui);
        s.replace_queue_from_page(None);
        assert_eq!(s.queue.items.len(), 1);
        assert_eq!(s.queue.items[0].key.source, "one");
        assert_eq!(s.local_playlist.tracks.len(), 2);
        s.clear_page(&ui);
        assert!(ui.get_playlist_query().is_empty());
        assert_eq!(ui.get_playlist_filter_index(), 0);
        Ok(())
    }
}

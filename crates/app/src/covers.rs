use super::{AppWindow, UiState, image_path, refresh_queue};
use music_core::{Item, ResourceKey};
use slint::Model;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
pub enum CoverKey {
    Item(ResourceKey),
    Account(ResourceKey),
}
pub struct Cover {
    pub key: CoverKey,
    pub url: String,
    pub domains: Vec<String>,
    pub generation: u64,
}

fn cache_path(root: &Path, url: &str) -> PathBuf {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hash);
    root.join(format!("{:016x}.png", hash.finish()))
}

/// Covers outlive individual queue pages. Keep recent key matches for changed
/// URLs without pinning the decoded pages. Older URLs still resolve on disk.
#[derive(Default)]
pub(super) struct QueueCovers {
    root: Option<PathBuf>,
    recent: RefCell<VecDeque<(ResourceKey, String)>>,
}

impl QueueCovers {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: Some(root),
            ..Default::default()
        }
    }

    fn remember(&self, paths: &HashMap<ResourceKey, (String, u64)>, cache_paths: bool) {
        let mut recent = self.recent.borrow_mut();
        recent.retain(|(key, _)| !paths.contains_key(key));
        if !cache_paths {
            return;
        }
        for (key, (path, _)) in paths {
            if recent.len() == 256 {
                recent.pop_front();
            }
            recent.push_back((key.clone(), path.clone()));
        }
    }

    pub fn resolve(&self, item: &Item) -> Option<String> {
        if item.key.source == "local" {
            return None;
        }
        if let Some((_, path)) = self
            .recent
            .borrow()
            .iter()
            .rev()
            .find(|(key, _)| key == &item.key)
        {
            return (&item.cover != path).then(|| path.clone());
        }
        if !item.cover.starts_with("http") {
            return None;
        }
        let path = cache_path(self.root.as_deref()?, &item.cover);
        path.is_file().then(|| path.to_string_lossy().into_owned())
    }
}

pub fn worker(
    root: PathBuf,
    generation: Arc<AtomicU64>,
) -> (
    mpsc::SyncSender<Cover>,
    mpsc::Receiver<(CoverKey, String, u64)>,
) {
    let (tx, rx) = mpsc::sync_channel::<Cover>(128);
    let (out, results) = mpsc::channel();
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let _ = std::fs::create_dir_all(&root);
        for job in rx {
            if (matches!(job.key, CoverKey::Item(_))
                && generation.load(Ordering::Relaxed) != job.generation)
                || !music_plugin_host::media_allowed(&job.url, &job.domains)
            {
                continue;
            }
            let path = cache_path(&root, &job.url);
            if !valid_cache(&path) {
                let result = (|| -> anyhow::Result<()> {
                    let r = client.get(&job.url).send()?.error_for_status()?;
                    let mut bytes = Vec::new();
                    r.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
                    anyhow::ensure!(bytes.len() <= 8 * 1024 * 1024, "cover too large");
                    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                        .with_guessed_format()?;
                    let mut limits = image::Limits::default();
                    limits.max_image_width = Some(4096);
                    limits.max_image_height = Some(4096);
                    limits.max_alloc = Some(64 * 1024 * 1024);
                    reader.limits(limits);
                    save_cache(&path, &reader.decode()?.thumbnail(320, 320))?;
                    Ok(())
                })();
                if result.is_err() {
                    continue;
                }
            }
            let _ = out.send((job.key, path.to_string_lossy().into_owned(), job.generation));
        }
    });
    (tx, results)
}

impl UiState {
    pub(super) fn apply_covers(
        &mut self,
        ui: &AppWindow,
        results: impl Iterator<Item = (CoverKey, String, u64)>,
        generation: u64,
    ) {
        // Scan each list once even when several cached images arrive in one tick.
        let mut paths = HashMap::new();
        for (key, path, page) in results {
            match key {
                CoverKey::Item(key) => {
                    paths.insert(key, (path, page));
                }
                CoverKey::Account(key) => {
                    if self.account_avatar.as_ref() == Some(&key) && key.source == self.source {
                        ui.set_account_avatar(image_path(&path));
                    }
                }
            }
        }
        if paths.is_empty() {
            return;
        }

        // Playback outlives its page. A preview need not be the queue's current item.
        if let Some(item) = &mut self.now_playing
            && let Some((path, _)) = paths.get(&item.key)
        {
            item.cover.clone_from(path);
            ui.set_now_cover(image_path(path));
        }
        if let Some(point) = &mut self.resume
            && let Some((path, _)) = paths.get(&point.item.key)
        {
            point.item.cover.clone_from(path);
        }
        let mut updates = Vec::new();
        let mut backed_match = false;
        for (index, item) in self.queue.items.loaded() {
            let Some((path, _)) = paths.get(&item.key) else {
                continue;
            };
            // A passive image reply must not turn a reloadable page into
            // a permanently resident edit. Render these covers by key.
            if self.queue.items.is_backed(index) {
                backed_match = true;
            } else if item.cover != *path {
                updates.push((index, path));
            }
        }
        self.queue_covers
            .remember(&paths, backed_match || self.queue.items.has_unloaded());
        if backed_match || !updates.is_empty() {
            for (index, path) in updates {
                if let Some(item) = self.queue.items.try_item_mut(index) {
                    item.cover.clone_from(path);
                }
            }
            refresh_queue(ui, self);
        }

        paths.retain(|_, (_, page)| *page == generation);
        if paths.is_empty() {
            return;
        }
        for item in self
            .online
            .iter_mut()
            .flat_map(|search| &mut search.items)
            .chain(&mut self.local_playlist.tracks)
        {
            if let Some((path, _)) = paths.get(&item.key) {
                item.cover.clone_from(path);
            }
        }
        let rows = ui.get_rows();
        for (i, item) in self.items.iter_mut().enumerate() {
            if let Some((path, _)) = paths.get(&item.key) {
                item.cover.clone_from(path);
                if let Some(mut row) = rows.row_data(i) {
                    row.cover = image_path(path);
                    rows.set_row_data(i, row);
                }
            }
        }
    }
}

fn valid_cache(path: &Path) -> bool {
    (|| -> anyhow::Result<()> {
        let mut reader = image::ImageReader::open(path)?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(320);
        limits.max_image_height = Some(320);
        limits.max_alloc = Some(2 * 1024 * 1024);
        reader.limits(limits);
        reader.decode()?;
        Ok(())
    })()
    .is_ok()
}

fn save_cache(path: &Path, cover: &image::DynamicImage) -> anyhow::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    cover.write_to(file.as_file_mut(), image::ImageFormat::Png)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_remote_cover_can_use_the_disk_cache_without_a_live_reply() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = QueueCovers::new(dir.path().into());
        let item = Item {
            key: ResourceKey {
                source: "plugin".into(),
                id: "1".into(),
            },
            cover: "https://fixture.invalid/cover".into(),
            ..Default::default()
        };
        assert!(cache.resolve(&item).is_none());
        let path = cache_path(dir.path(), &item.cover);
        save_cache(&path, &image::DynamicImage::new_rgb8(16, 16))?;
        assert_eq!(cache.resolve(&item).as_deref(), path.to_str());
        Ok(())
    }

    #[cfg(feature = "ui-smoke")]
    #[test]
    fn late_covers_target_the_preview_and_resume_track_independently() -> anyhow::Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cover.png");
        save_cache(&path, &image::DynamicImage::new_rgb8(32, 32))?;
        let path = path.to_string_lossy().into_owned();
        let track = |source: &str| music_core::Item {
            key: ResourceKey {
                source: source.into(),
                id: "same-id".into(),
            },
            kind: "track".into(),
            ..Default::default()
        };
        let song = track("original");
        let preview = track("alternative");
        let mut state = UiState::new(Default::default(), Default::default(), vec![]);
        state.queue.items.push(song.clone());
        state.queue.index = Some(0);
        state.resume = Some(crate::resume::ResumePoint {
            item: song.clone(),
            start: Default::default(),
        });
        state.previewing = true;
        state.now_playing = Some(preview.clone());
        state.items.push(preview.clone());
        state.update_rows(&ui);

        let result = |item: &music_core::Item, page| {
            std::iter::once((CoverKey::Item(item.key.clone()), path.clone(), page))
        };
        state.apply_covers(&ui, result(&song, 1), 2);
        assert_eq!(state.queue.items.item(0).cover, path);
        assert_eq!(state.resume.as_ref().unwrap().item.cover, path);
        assert!(state.now_playing.as_ref().unwrap().cover.is_empty());
        assert_eq!(ui.get_now_cover().size().width, 0);

        state.apply_covers(&ui, result(&preview, 1), 2);
        assert_eq!(state.now_playing.as_ref().unwrap().cover, path);
        assert_eq!(ui.get_now_cover().size().width, 32);
        assert!(state.items[0].cover.is_empty());
        state.apply_covers(&ui, result(&preview, 2), 2);
        assert_eq!(state.items[0].cover, path);
        assert_eq!(ui.get_rows().row_data(0).unwrap().cover.size().width, 32);
        Ok(())
    }

    #[test]
    fn truncated_cover_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover.png");
        let cover = image::DynamicImage::new_rgb8(32, 32);
        save_cache(&path, &cover).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        assert!(!valid_cache(&path));
        save_cache(&path, &cover).unwrap();
        assert!(valid_cache(&path));
    }
}

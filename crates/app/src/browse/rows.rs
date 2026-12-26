use super::*;

fn card_groups(items: &[Item], start: usize) -> Vec<CardGroup> {
    let mut groups: Vec<CardGroup> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(group) = groups.last_mut()
            && group.title.as_str() == item.section
            && group.compact == item.compact
        {
            group.count += 1;
        } else {
            groups.push(CardGroup {
                title: item.section.clone().into(),
                start: (start + index) as i32,
                count: 1,
                compact: item.compact,
            });
        }
    }
    groups
}

impl UiState {
    fn page_row(&self, item: &Item, local_playlist: bool) -> Row {
        let mut result = row(item, &self.plugins);
        let plugin = self
            .plugins
            .iter()
            .find(|(m, enabled)| *enabled && m.id == item.key.source)
            .map(|(m, _)| m);
        let anonymous = plugin.is_some_and(|m| m.capabilities.iter().any(|c| c == "anonymous"));
        let can_download = plugin
            .is_some_and(|m| !m.media.is_empty() && m.capabilities.iter().any(|c| c == "download"));
        result.show_download = item.kind == "track" && can_download;
        result.account_actions = (item.kind == "track"
            && (item.key.source == "local" || item.use_local_favorites))
            || (matches!(item.kind.as_str(), "track" | "album")
                && plugin.is_some_and(Manifest::supports_likes));
        let favorite = favorites::FavoriteKey::of(item);
        result.liked = item.kind == "track" && self.is_liked(&favorite);
        result.like_pending = item.kind == "track" && self.pending_likes.contains(&favorite);
        result.remove_pending = self.is_remove_pending(item);
        if local_playlist {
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
    }

    pub(crate) fn update_rows(&self, ui: &AppWindow) {
        ui.set_card_groups(ModelRc::new(VecModel::from(card_groups(&self.items, 0))));
        let local_playlist = ui.get_local_playlist();
        let list: Vec<_> = self
            .items
            .iter()
            .map(|item| self.page_row(item, local_playlist))
            .collect();
        ui.set_page_has_video(list.iter().any(|r| r.show_video));
        if local_playlist {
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

    pub(super) fn append_local_rows(&self, ui: &AppWindow, start: usize) {
        let row_model = ui.get_rows();
        let group_model = ui.get_card_groups();
        let (Some(rows), Some(groups)) = (
            row_model.as_any().downcast_ref::<VecModel<Row>>(),
            group_model.as_any().downcast_ref::<VecModel<CardGroup>>(),
        ) else {
            return self.update_rows(ui);
        };
        if rows.row_count() != start || groups.row_count() == 0 {
            return self.update_rows(ui);
        }
        let last = groups.row_count() - 1;
        let Some(mut tail) = groups
            .row_data(last)
            .filter(|group| group.start.checked_add(group.count) == Some(start as i32))
        else {
            return self.update_rows(ui);
        };
        let items = &self.items[start..];
        if items.is_empty() {
            return;
        }

        // Keep existing rows, including covers and favorite state updated asynchronously.
        let batch: Vec<_> = items
            .iter()
            .map(|item| self.page_row(item, false))
            .collect();
        ui.set_page_has_video(ui.get_page_has_video() || batch.iter().any(|row| row.show_video));
        rows.extend(batch);

        // Only the previous page's final group can continue across this boundary.
        let mut added = card_groups(items, start).into_iter().peekable();
        if let Some(first) =
            added.next_if(|group| group.title == tail.title && group.compact == tail.compact)
        {
            tail.count += first.count;
            groups.set_row_data(last, tail);
        }
        if added.peek().is_some() {
            groups.extend(added);
        }
    }
}

#[cfg(all(test, feature = "ui-smoke"))]
mod tests {
    use super::*;
    use music_library::PAGE_SIZE;

    fn item(id: usize, kind: &str) -> Item {
        Item {
            key: ResourceKey {
                source: "local".into(),
                id: id.to_string(),
            },
            kind: kind.into(),
            ..Default::default()
        }
    }

    fn finish(
        state: &mut UiState,
        ui: &AppWindow,
        offset: usize,
        items: Vec<Item>,
    ) -> mpsc::Receiver<Job> {
        let (jobs, rx) = mpsc::channel();
        let page = Page {
            offset: offset as u64,
            more: items.len() == PAGE_SIZE,
            items,
            ..Default::default()
        };
        let reply = Reply {
            source: "local".into(),
            op: "library".into(),
            args: json!({"offset": offset}),
            generation: 1,
            value: Ok(json!(page)),
        };
        state.finish_page(
            ui,
            &jobs,
            &AtomicU64::new(1),
            &mpsc::channel().0,
            &mpsc::sync_channel(1).0,
            reply,
        );
        rx
    }

    #[test]
    fn loading_more_keeps_the_existing_model_and_patched_rows() -> Result<()> {
        let _clock = test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut state = UiState::new(Queue::default(), Default::default(), vec![]);
        let tracks = (0..PAGE_SIZE).map(|id| item(id, "track")).collect();
        let likes = finish(&mut state, &ui, 0, tracks).try_recv()?;
        state.finish_like_query(
            &ui,
            Reply {
                source: likes.source,
                op: likes.request.op,
                args: likes.request.args,
                generation: likes.generation,
                value: Ok(json!({"0":true})),
            },
        );
        let rows = ui.get_rows();
        let mut first = rows.row_data(0).unwrap();
        first.cover = slint::Image::from_rgb8(slint::SharedPixelBuffer::new(2, 2));
        rows.set_row_data(0, first);

        let next = item(PAGE_SIZE, "track");
        state
            .pending_likes
            .insert(favorites::FavoriteKey::of(&next));
        let likes = finish(&mut state, &ui, PAGE_SIZE, vec![next]).try_recv()?;
        assert_eq!(likes.request.args["ids"], json!([PAGE_SIZE.to_string()]));
        assert_eq!(rows.row_count(), PAGE_SIZE + 1);
        let first = rows.row_data(0).unwrap();
        assert!(first.liked);
        assert_eq!(first.cover.size().width, 2);
        assert!(rows.row_data(PAGE_SIZE).unwrap().like_pending);
        assert!(!ui.get_more());

        // A new first page replaces the list instead of extending it.
        finish(&mut state, &ui, 0, vec![item(73, "track")]);
        assert_eq!(ui.get_rows().row_count(), 1);
        assert_eq!(ui.get_rows().row_data(0).unwrap().resource, "local:73");
        Ok(())
    }

    #[test]
    fn card_sections_merge_across_pages_and_reset_on_navigation() -> Result<()> {
        let _clock = test_ui::test_clock()?;
        let ui = AppWindow::new()?;
        let mut state = UiState::new(Queue::default(), Default::default(), vec![]);
        let albums = (0..PAGE_SIZE).map(|id| item(id, "album")).collect();
        finish(&mut state, &ui, 0, albums);
        let groups = ui.get_card_groups();
        let mut compact = item(PAGE_SIZE + 1, "album");
        compact.compact = true;
        let mut section = item(PAGE_SIZE + 2, "album");
        section.section = "B".into();
        finish(
            &mut state,
            &ui,
            PAGE_SIZE,
            vec![item(PAGE_SIZE, "album"), compact, section],
        );
        assert_eq!(groups.row_count(), 3);
        assert_eq!(groups.row_data(0).unwrap().count, PAGE_SIZE as i32 + 1);
        assert!(groups.row_data(1).unwrap().compact);
        assert_eq!(groups.row_data(2).unwrap().start, PAGE_SIZE as i32 + 2);
        assert_eq!(groups.row_data(2).unwrap().title, "B");
        assert!(ui.get_cards());
        state.clear_page(&ui);
        assert!(!ui.get_cards());
        assert_eq!(ui.get_rows().row_count(), 0);
        assert_eq!(ui.get_card_groups().row_count(), 0);
        Ok(())
    }
}

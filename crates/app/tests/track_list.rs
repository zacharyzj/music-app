mod support;
use music_app_ui::{AppWindow, LocalPlaylistKind, Row, TrackDownloadState};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize, VecModel};
use std::{cell::RefCell, rc::Rc};
use support::{click, test_clock};

#[test]
fn scrolled_track_actions_and_tooltips() -> anyhow::Result<()> {
    let advance = test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.set_can_download(true);
    ui.set_page_account_actions(true);
    ui.set_playlist_filter_sources(
        ["全部来源".into(), "仅看无源".into(), "本地音乐".into()].into(),
    );
    let tracks = Rc::new(VecModel::from(
        (1..=100)
            .map(|i| Row {
                resource: format!("source:{i}").into(),
                kind: "track".into(),
                title: format!("歌曲 {i}").into(),
                account_actions: true,
                show_download: true,
                download_hint: "下载到本地音乐库".into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_rows(tracks.clone().into());
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    ui.on_row_action(move |i, action| log.borrow_mut().push((i, action.to_string())));
    let searches = Rc::new(RefCell::new(Vec::new()));
    let log = searches.clone();
    ui.on_search(move |text, kind| log.borrow_mut().push((text.to_string(), kind)));

    for (w, h, y, buttons, gap) in [
        (1240, 820, 210., [988., 1038., 1088., 1138., 1188.], 1063.),
        (720, 480, 196., [552., 584., 616., 648., 680.], 600.),
    ] {
        window.set_size(PhysicalSize::new(w, h));
        window.take_snapshot()?;
        let viewport = LogicalPosition::new((w - 330) as f32, 242.);
        for delta_y in [10000., -4970.] {
            window.dispatch_event(WindowEvent::PointerScrolled {
                position: viewport,
                delta_x: 0.,
                delta_y,
            });
            advance(400);
        }
        window.take_snapshot()?;
        let index = 71;
        let mut row = tracks.row_data(index).unwrap();
        row.liked = false;
        row.download_blocked = false;
        tracks.set_row_data(index, row.clone());
        ui.set_local_playlist_kind(LocalPlaylistKind::None);
        advance(400);
        window.take_snapshot()?;
        let check_at = |x, y, expected: Option<&str>| {
            click(window, x, y);
            // ScrollView defers pointer dispatch while it distinguishes a click from a drag.
            advance(160);
            let expected: Vec<_> = expected
                .into_iter()
                .map(|name| (index as i32, name.to_owned()))
                .collect();
            assert_eq!(events.take(), expected, "click at {x}, {y} in width {w}");
        };
        let check = |x, expected| check_at(x, y, expected);
        let title_x = if w == 1240 { 370. } else { 310. };
        check(title_x, None);
        click(window, title_x, y + 70.);
        advance(160);
        assert!(
            events.take().is_empty(),
            "clicks on different tracks must not start playback"
        );
        check(title_x, None);
        check(title_x, Some("open"));
        for (x, action) in buttons.into_iter().zip([
            Some("open"),
            Some("add"),
            Some("download"),
            Some("like"),
            None,
        ]) {
            check(x, action);
        }
        check(gap, None);
        window.dispatch_event(WindowEvent::PointerExited);
        advance(600);
        let download_icon = || -> anyhow::Result<Vec<_>> {
            let frame = window.take_snapshot()?;
            let x = buttons[2] as usize;
            Ok(frame
                .as_slice()
                .chunks_exact(w as usize)
                .skip(y as usize - 12)
                .take(24)
                .flat_map(|line| line[x - 12..x + 12].iter().copied())
                .collect())
        };
        let mut icons = vec![download_icon()?];
        for (phase, blocked) in [
            (TrackDownloadState::Queued, true),
            (TrackDownloadState::Downloading, true),
            (TrackDownloadState::Saved, true),
            (TrackDownloadState::Retry, false),
        ] {
            row.download_state = phase;
            row.download_blocked = blocked;
            tracks.set_row_data(index, row.clone());
            let icon = download_icon()?;
            assert!(
                !icons.contains(&icon),
                "download icon for {phase:?} in width {w}"
            );
            icons.push(icon);
            check(buttons[2], (!blocked).then_some("download"));
            window.dispatch_event(WindowEvent::PointerExited);
            advance(600);
        }
        row.download_state = TrackDownloadState::Ready;
        row.liked = true;
        row.download_blocked = true;
        row.download_hint = "音乐源未开放这首歌的下载".into();
        tracks.set_row_data(index, row);
        window.take_snapshot()?;
        check(buttons[2], None);
        check(buttons[3], Some("unlike"));
        check(buttons[4], Some("unlike"));
        ui.set_search_text("全局关键词".into());
        ui.set_search_kind(2);
        ui.set_local_playlist_kind(LocalPlaylistKind::Custom);
        ui.set_suggestions(["全局搜索建议".into()].into());
        window.take_snapshot()?;
        let margin = if w == 1240 { 24. } else { 16. };
        let search_x = w as f32 - margin - 16.;
        let search_y = margin + 16.;
        click(window, search_x, search_y);
        assert!(searches.take().is_empty());
        let (local_y, toolbar_y) = if w == 1240 {
            (216., 126.)
        } else {
            (198., 114.)
        };
        let detail_x = buttons[3];
        check_at(title_x, local_y, None);
        check_at(title_x, local_y, Some("open"));
        check_at(detail_x, local_y, Some("details"));
        check_at(buttons[4], local_y, Some("remove"));
        ui.set_local_playlist_kind(LocalPlaylistKind::Favorites);
        window.take_snapshot()?;
        check_at(detail_x, local_y, Some("details"));
        check_at(buttons[4], local_y, Some("remove"));
        click(window, search_x, search_y);
        assert!(searches.take().is_empty());
        click(window, w as f32 - 220., toolbar_y);
        window.dispatch_event(WindowEvent::KeyPressed { text: "m".into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: "m".into() });
        assert_eq!(ui.get_playlist_query(), "m");
        ui.set_playlist_query("".into());
        for (key, expected) in [(Key::DownArrow, 1), (Key::UpArrow, 0)] {
            click(window, w as f32 - 48., toolbar_y);
            advance(160);
            for key in [key, Key::Return] {
                window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
                window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            }
            assert_eq!(ui.get_playlist_filter_index(), expected);
        }
        let mut unavailable = tracks.row_data(index).unwrap();
        unavailable.disabled = true;
        tracks.set_row_data(index, unavailable.clone());
        window.take_snapshot()?;
        check_at(title_x, local_y, Some("details"));
        check_at(detail_x, local_y, Some("details"));
        ui.set_suggestions(Default::default());
        ui.set_local_playlist_kind(LocalPlaylistKind::None);
        window.take_snapshot()?;
        click(window, search_x, search_y);
        assert_eq!(searches.take(), [("全局关键词".to_owned(), 2)]);
        check(title_x, None);
        check(title_x, None);
        unavailable.disabled = false;
        tracks.set_row_data(index, unavailable);
        window.take_snapshot()?;
        let neighbor = tracks.row_data(index + 1).unwrap();
        let mut album = neighbor.clone();
        album.kind = "album".into();
        tracks.set_row_data(index + 1, album);
        window.take_snapshot()?;
        click(window, title_x, y + 70.);
        advance(160);
        assert_eq!(events.take(), [(index as i32 + 1, "open".to_owned())]);
        tracks.set_row_data(index + 1, neighbor);

        for x in buttons {
            window.dispatch_event(WindowEvent::PointerExited);
            advance(600);
            let position = LogicalPosition::new(x, y);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            advance(200);
            let before = window.take_snapshot()?;
            advance(600);
            let hover = window.take_snapshot()?;
            assert!(
                before.as_bytes() != hover.as_bytes(),
                "missing tooltip at {x} in width {w}"
            );
            if w == 1240
                && x == buttons[1]
                && let Some(path) = std::env::var_os("MUSIC_ROW_HOVER_CAPTURE")
            {
                image::save_buffer(
                    path,
                    hover.as_bytes(),
                    hover.width(),
                    hover.height(),
                    image::ColorType::Rgba8,
                )?;
            }
            window.dispatch_event(WindowEvent::PointerExited);
            advance(600);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            advance(200);
            assert!(
                before.as_bytes() == window.take_snapshot()?.as_bytes(),
                "tooltip still visible at {x} in width {w}"
            );
        }
        let mut video = tracks.row_data(index).unwrap();
        video.show_video = true;
        tracks.set_row_data(index, video.clone());
        ui.set_page_has_video(true);
        window.take_snapshot()?;
        check(buttons[0], Some("video"));
        video.disabled = true;
        tracks.set_row_data(index, video.clone());
        window.take_snapshot()?;
        check(buttons[0], None);
        video.disabled = false;
        video.show_video = false;
        tracks.set_row_data(index, video);
        ui.set_page_has_video(false);
    }
    window.dispatch_event(WindowEvent::PointerExited);
    advance(800);
    // The feedback stays above the player and gives each new action its full display time.
    let notice_area = || -> anyhow::Result<Vec<_>> {
        let frame = window.take_snapshot()?;
        Ok(frame
            .as_slice()
            .chunks_exact(frame.width() as usize)
            .skip(316)
            .take(60)
            .flat_map(|line| line[160..560].iter().copied())
            .collect())
    };
    let resting = notice_area()?;
    ui.invoke_notify_row("已加入播放队列".into());
    assert!(
        resting != notice_area()?,
        "no visible feedback after adding a track"
    );
    advance(3000);
    ui.invoke_notify_row("已取消喜欢".into());
    advance(1800);
    assert!(
        resting != notice_area()?,
        "the second action's feedback expired too soon"
    );
    advance(2300);
    assert!(resting == notice_area()?, "feedback should dismiss itself");
    ui.set_queue(tracks.clone().into());
    ui.set_show_queue(true);
    let logged = events.clone();
    ui.on_queue_action(move |i, action| logged.borrow_mut().push((i, action.to_string())));
    window.take_snapshot()?;
    for (x, action) in [
        (535., None),
        (535., Some("play")),
        (634., Some("play")),
        (673., Some("remove")),
    ] {
        click(window, x, 130.);
        advance(160);
        let expected: Vec<_> = action.into_iter().map(|a| (0, a.to_owned())).collect();
        assert_eq!(events.take(), expected, "queue click at {x}");
    }
    let mut video = tracks.row_data(0).unwrap();
    video.show_video = true;
    tracks.set_row_data(0, video);
    window.take_snapshot()?;
    click(window, 634., 130.);
    advance(160);
    assert_eq!(events.take(), [(0, "video".into())]);
    Ok(())
}

#[test]
fn deep_track_page_renders_only_visible_songs_and_keeps_load_more_reachable() -> anyhow::Result<()>
{
    let advance = test_clock()?;
    let ui = AppWindow::new()?;
    let reads = Rc::new(RefCell::new(std::collections::HashSet::new()));
    let seen = reads.clone();
    ui.set_rows(slint::ModelRc::new(slint::ModelExt::map(
        10_000usize,
        move |i| {
            seen.borrow_mut().insert(i);
            Row {
                resource: format!("local:{i}").into(),
                title: format!("Song {i}").into(),
                kind: "track".into(),
                ..Default::default()
            }
        },
    )));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let events = actions.clone();
    ui.on_action(move |op| events.borrow_mut().push(op.to_string()));
    ui.set_more(true);
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    window.set_size(PhysicalSize::new(720, 480));
    window.take_snapshot()?;
    window.dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(390., 242.),
        delta_x: 0.,
        delta_y: -710_000.,
    });
    advance(400);
    window.take_snapshot()?;
    assert!(reads.borrow().contains(&9_999));
    assert!(reads.borrow().len() < 64);
    click(window, 390., 316.);
    advance(160);
    assert_eq!(actions.take(), ["more"]);
    Ok(())
}

#[test]
fn long_queue_reads_visible_rows_and_follows_playback_after_scrolling() -> anyhow::Result<()> {
    let advance = test_clock()?;
    let ui = AppWindow::new()?;
    let reads = Rc::new(RefCell::new(std::collections::HashSet::new()));
    let seen = reads.clone();
    let queue = slint::ModelExt::map(10_000usize, move |i| {
        seen.borrow_mut().insert(i);
        Row {
            resource: format!("local:{i}").into(),
            title: format!("歌曲 {i}").into(),
            kind: "track".into(),
            ..Default::default()
        }
    });
    ui.set_queue(slint::ModelRc::new(queue));
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    ui.on_queue_action(move |i, action| log.borrow_mut().push((i, action.to_string())));
    ui.set_queue_index(0);
    ui.set_show_queue(true);
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    window.set_size(PhysicalSize::new(720, 480));
    let play_at = |y, expected| -> anyhow::Result<()> {
        advance(400);
        window.take_snapshot()?;
        click(window, 634., y);
        advance(160);
        assert_eq!(events.take(), [(expected, "play".to_owned())]);
        Ok(())
    };
    play_at(130., 0)?;
    window.dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(526., 210.),
        delta_x: 0.,
        delta_y: -128.,
    });
    play_at(130., 2)?;
    ui.set_queue_index(9_999);
    play_at(329., 9_999)?;
    ui.set_queue_index(5_000);
    play_at(194., 5_000)?;
    let reads = reads.borrow();
    assert!(reads.contains(&9_999) && reads.contains(&5_000));
    assert!(reads.len() < 64, "read {} distinct queue rows", reads.len());
    Ok(())
}

#[test]
fn playlist_remove_button_and_confirmation_dialog() -> anyhow::Result<()> {
    let advance = test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.set_can_download(true);
    ui.set_page_account_actions(true);
    ui.set_heading("我的歌单".into());
    ui.set_status("2 项".into());
    let tracks = Rc::new(VecModel::from(vec![
        Row {
            resource: "netease:1".into(),
            kind: "track".into(),
            title: "不得不爱".into(),
            subtitle: "潘玮柏 / 弦子".into(),
            album: "高手".into(),
            duration: "04:41".into(),
            account_actions: true,
            show_download: true,
            liked: true,
            download_hint: "下载到本地音乐库".into(),
            ..Default::default()
        },
        Row {
            resource: "netease:2".into(),
            kind: "track".into(),
            title: "Seve".into(),
            subtitle: "Tez Cadey".into(),
            album: "Seve".into(),
            duration: "03:29".into(),
            account_actions: true,
            show_download: true,
            liked: false,
            download_hint: "下载到本地音乐库".into(),
            ..Default::default()
        },
    ]));
    ui.set_rows(tracks.clone().into());

    let row_events = Rc::new(RefCell::new(Vec::new()));
    let log = row_events.clone();
    ui.on_row_action(move |i, action| log.borrow_mut().push((i, action.to_string())));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    ui.on_action(move |name| log.borrow_mut().push(name.to_string()));
    let confirmations = Rc::new(RefCell::new(Vec::new()));
    let log = confirmations.clone();
    let weak = ui.as_weak();
    ui.on_confirm_playlist_remove(move |confirmed| {
        log.borrow_mut().push(confirmed);
        if let Some(ui) = weak.upgrade() {
            ui.set_show_remove_confirm(false);
        }
    });

    window.set_size(PhysicalSize::new(1240, 820));
    window.take_snapshot()?;

    // Remote editable playlist: heart toggles like/unlike, close deletes from playlist for both liked and unliked rows.
    ui.set_remote_playlist(true);
    ui.set_playlist_can_remove(true);
    ui.set_playlist_remove_hint("从歌单删除这首歌".into());
    window.take_snapshot()?;
    let row0_y = 212.;
    let row1_y = 282.;
    let heart_x = 1138.;
    let close_x = 1188.;
    click(window, heart_x, row0_y);
    advance(160);
    assert_eq!(row_events.take(), [(0, "unlike".to_owned())]);
    click(window, close_x, row0_y);
    advance(160);
    assert_eq!(row_events.take(), [(0, "remove".to_owned())]);
    click(window, close_x, row1_y);
    advance(160);
    assert_eq!(row_events.take(), [(1, "remove".to_owned())]);

    // Pending removal disables the row's close button.
    let mut pending = tracks.row_data(0).unwrap();
    pending.remove_pending = true;
    tracks.set_row_data(0, pending.clone());
    window.take_snapshot()?;
    click(window, close_x, row0_y);
    advance(160);
    assert!(row_events.take().is_empty());
    pending.remove_pending = false;
    tracks.set_row_data(0, pending);

    // Non-editable remote playlist: close button is disabled even when the song is liked.
    ui.set_playlist_can_remove(false);
    ui.set_playlist_remove_hint("仅支持从自己创建的歌单删除".into());
    window.take_snapshot()?;
    click(window, close_x, row0_y);
    advance(160);
    assert!(row_events.take().is_empty());

    // Confirmation dialog blocks global shortcuts, supports Escape, Cancel, and Confirm.
    ui.set_playlist_can_remove(true);
    ui.set_remove_confirm_title("从歌单删除歌曲".into());
    ui.set_remove_confirm_message("确认把《Seve》从歌单「我的歌单」中删除？".into());
    ui.set_remove_confirm_notice(
        "提醒：此操作会直接从网易云音乐歌单中删除这首歌，不会影响「喜欢的歌曲」。".into(),
    );
    ui.set_show_remove_confirm(true);
    window.take_snapshot()?;
    if let Some(path) = std::env::var_os("MUSIC_REMOVE_CONFIRM_CAPTURE") {
        let frame = window.take_snapshot()?;
        image::save_buffer(
            path,
            frame.as_bytes(),
            frame.width(),
            frame.height(),
            image::ColorType::Rgba8,
        )?;
    }
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert!(
        actions.take().is_empty(),
        "modal must block space playback shortcut"
    );
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    assert_eq!(confirmations.take(), [false]);
    assert!(!ui.get_show_remove_confirm());

    // Click Cancel and Confirm buttons inside the centered 420px modal.
    for (dark, w, h) in [(true, 1240, 820), (false, 720, 480)] {
        ui.set_dark(dark);
        window.set_size(PhysicalSize::new(w, h));
        ui.set_show_remove_confirm(true);
        window.take_snapshot()?;
        let dialog_right = w as f32 / 2. + 210.;
        let button_y = h as f32 / 2. + 74.;
        // Confirm button is on the right edge (padding 20px, width ~82px).
        click(window, dialog_right - 56., button_y);
        advance(160);
        assert_eq!(confirmations.take(), [true], "confirm click in {w}x{h}");
        assert!(!ui.get_show_remove_confirm());

        ui.set_show_remove_confirm(true);
        window.take_snapshot()?;
        // Cancel button sits 8px to the left of Confirm (width ~60px).
        click(window, dialog_right - 134., button_y);
        advance(160);
        assert_eq!(confirmations.take(), [false], "cancel click in {w}x{h}");
        assert!(!ui.get_show_remove_confirm());
    }
    Ok(())
}

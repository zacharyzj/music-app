mod support;

use music_app_ui::{AppWindow, CardGroup, LocalPlaylistKind, Nav, Row};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize, VecModel, Window};
use std::{cell::RefCell, rc::Rc};

fn key(window: &Window, key: Key) {
    window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

fn right_click(window: &Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Right;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    // Start keyboard navigation with no hovered menu entry.
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(0.0, 0.0),
    });
}

fn capture(window: &Window, name: &str) -> anyhow::Result<()> {
    if let Some(dir) = std::env::var_os("MUSIC_API_TRACK_MENU_CAPTURE_DIR") {
        let frame = window.take_snapshot()?;
        image::RgbaImage::from_raw(frame.width(), frame.height(), frame.as_bytes().to_vec())
            .unwrap()
            .save(std::path::PathBuf::from(dir).join(format!("{name}.png")))?;
    }
    Ok(())
}

#[test]
fn right_click_uses_the_scrolled_track_without_starting_playback() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.set_playlist_names(["加入播放队列".into(), "通勤".into(), "收藏".into()].into());
    let rows = Rc::new(VecModel::from(
        (1..=100)
            .map(|i| Row {
                resource: format!("qishui:{i}").into(),
                kind: "track".into(),
                title: format!("歌曲 {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_rows(rows.clone().into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let events = actions.clone();
    ui.on_row_action(move |row, action| events.borrow_mut().push((row, action.to_string())));
    let additions = Rc::new(RefCell::new(Vec::new()));
    let events = additions.clone();
    ui.on_row_playlist_add(move |row, playlist| events.borrow_mut().push((row, playlist)));
    let creates = Rc::new(RefCell::new(Vec::new()));
    let events = creates.clone();
    let weak = ui.as_weak();
    ui.on_row_playlist_create(move |row| {
        events.borrow_mut().push(row);
        weak.unwrap().set_show_playlist_create(true);
    });
    let names = Rc::new(RefCell::new(Vec::new()));
    let events = names.clone();
    ui.on_playlist_create_and_add(move |name| {
        events.borrow_mut().push(name.to_string());
        true
    });
    for (w, h, x, y) in [(1240, 820, 370.0, 210.0), (720, 480, 310.0, 196.0)] {
        ui.set_dark(w == 1240);
        window.set_size(PhysicalSize::new(w, h));
        window.take_snapshot()?;
        for delta_y in [10000.0, -4970.0] {
            window.dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new((w - 330) as f32, 242.0),
                delta_x: 0.0,
                delta_y,
            });
            advance(400);
        }
        window.take_snapshot()?;
        support::click(window, x, y);
        advance(160);
        assert!(actions.borrow().is_empty());
        right_click(window, x, y);
        advance(160);
        assert!(actions.borrow().is_empty());
        let frame = window.take_snapshot()?;
        let pixel = 4 * ((y as usize + 10) * frame.width() as usize + x as usize + 12);
        let expected = if w == 1240 {
            [27, 27, 35]
        } else {
            [255, 255, 255]
        };
        assert_eq!(&frame.as_bytes()[pixel..pixel + 3], &expected);
        capture(window, &format!("track-menu-{w}"))?;
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "details".to_owned())]);

        right_click(window, x, y);
        key(window, Key::UpArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "play-next".to_owned())]);

        // Right-clicking an action button opens the same menu, without invoking that button.
        right_click(window, (w - 52) as f32, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "details".to_owned())]);

        right_click(window, x, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::DownArrow);
        key(window, Key::RightArrow);
        key(window, Key::DownArrow);
        key(window, Key::DownArrow);
        key(window, Key::DownArrow);
        capture(window, &format!("track-menu-playlists-{w}"))?;
        key(window, Key::Return);
        assert_eq!(additions.take(), [(71, 1)]);
        assert!(actions.borrow().is_empty());

        right_click(window, x, y);
        window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x + 20.0, y + 55.0),
        });
        advance(300);
        let submenu_x = if x + 414.0 > w as f32 {
            x - 216.0
        } else {
            x + 194.0
        };
        support::click(window, submenu_x + 20.0, y + 39.0 + 55.0);
        assert_eq!(additions.take(), [(71, 0)]);

        let mut unavailable = rows.row_data(71).unwrap();
        unavailable.disabled = true;
        rows.set_row_data(71, unavailable);
        right_click(window, x, y);
        advance(160);
        key(window, Key::UpArrow);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "details".to_owned())]);

        // Creation remains available when the menu has no saved playlists.
        ui.set_playlist_names(["加入播放队列".into()].into());
        right_click(window, x, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::DownArrow);
        key(window, Key::RightArrow);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert!(additions.borrow().is_empty());
        assert_eq!(creates.take(), [71]);
        assert!(ui.get_show_playlist_create());
        window.take_snapshot()?;
        for text in ["M", "i", "x"] {
            window.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
            window.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
        }
        key(window, Key::Return);
        assert_eq!(names.take(), ["Mix"]);
        assert!(!ui.get_show_playlist_create());
        let mut local = rows.row_data(71).unwrap();
        local.resource = "local:track-id".into();
        rows.set_row_data(71, local);
        right_click(window, x, y);
        key(window, Key::UpArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "open-track-folder".to_owned())]);
        let mut non_track = rows.row_data(71).unwrap();
        non_track.resource = "qishui:72".into();
        non_track.kind = "playlist".into();
        rows.set_row_data(71, non_track.clone());
        right_click(window, x, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert!(actions.borrow().is_empty());
        assert!(additions.borrow().is_empty());
        non_track.kind = "track".into();
        non_track.disabled = false;
        rows.set_row_data(71, non_track);
        ui.set_playlist_names(["加入播放队列".into(), "通勤".into(), "收藏".into()].into());
        ui.set_local_playlist_kind(LocalPlaylistKind::None);
    }
    Ok(())
}

#[test]
fn queue_context_menu_follows_the_current_track_and_never_triggers_play() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    window.set_size(PhysicalSize::new(720, 480));
    let tracks = (0..30)
        .map(|i| Row {
            resource: format!("netease:{i}").into(),
            kind: "track".into(),
            title: format!("歌曲 {i}").into(),
            recommended: i % 2 == 0,
            disabled: i == 14,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    ui.set_rows(Rc::new(VecModel::from(tracks.clone())).into());
    ui.set_queue(Rc::new(VecModel::from(tracks)).into());
    ui.set_queue_index(11);
    ui.set_queue_next(12);
    ui.set_playback_mode(music_app_ui::PlayerMode::Heartbeat);
    ui.set_heading("喜欢的歌曲".into());
    ui.set_now_title("歌曲 11".into());
    ui.set_status("30 项".into());
    ui.set_source_index(1);
    let events = Rc::new(RefCell::new(Vec::new()));
    let logged = events.clone();
    ui.on_queue_action(move |i, action| logged.borrow_mut().push((i, action.to_string())));
    ui.on_row_action(|_, _| panic!("queue menu must not act on the source playlist"));
    window.take_snapshot()?;
    support::click(window, 477., 415.);
    assert!(ui.get_show_queue());
    window.take_snapshot()?;
    advance(160);
    capture(window, "heartbeat-queue")?;
    right_click(window, 526., 258.);
    advance(160);
    assert!(events.borrow().is_empty());
    capture(window, "queue-menu")?;
    key(window, Key::DownArrow);
    key(window, Key::Return);
    assert_eq!(events.take(), [(12, "play-next".into())]);
    ui.set_queue_index(12);
    ui.set_queue_next(13);
    advance(160);
    window.take_snapshot()?;
    for y in [194., 322.] {
        right_click(window, 526., y);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert!(events.borrow().is_empty());
    }
    right_click(window, 673., 258.);
    key(window, Key::UpArrow);
    key(window, Key::Return);
    assert_eq!(events.take(), [(13, "play-next".into())]);
    Ok(())
}

#[test]
fn local_playlist_cards_and_sidebar_open_the_folder_without_navigating() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    window.set_size(PhysicalSize::new(1240, 820));
    ui.set_nav(
        [Nav {
            title: "本地歌单".into(),
        }]
        .into(),
    );
    ui.set_cards(true);
    ui.set_card_groups(
        [CardGroup {
            count: 2,
            ..Default::default()
        }]
        .into(),
    );
    let playlist = |resource: &str| Row {
        resource: resource.into(),
        kind: "playlist".into(),
        title: "测试歌单".into(),
        ..Default::default()
    };
    ui.set_rows([playlist("local:one"), playlist("netease:one")].into());
    let opened = Rc::new(RefCell::new(0));
    let events = opened.clone();
    ui.on_open_playlist_folder(move || *events.borrow_mut() += 1);
    ui.on_navigate(|_| panic!("right-click must not navigate"));
    ui.on_row_action(|_, _| panic!("right-click must not open playlist"));
    window.take_snapshot()?;
    for (x, y, count) in [(84.0, 205.0, 1), (280.0, 230.0, 2), (530.0, 230.0, 2)] {
        right_click(window, x, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert_eq!(*opened.borrow(), count);
    }
    Ok(())
}

#[test]
fn download_dialog_confirms_the_selected_quality_and_allows_canceling() -> anyhow::Result<()> {
    let _advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    window.set_size(PhysicalSize::new(1240, 820));
    ui.set_download_title("测试歌曲".into());
    ui.set_download_quality_options(["默认音质".into(), "无损".into()].into());
    let choices = Rc::new(RefCell::new(Vec::new()));
    let events = choices.clone();
    let weak = ui.as_weak();
    ui.on_download_quality_chosen(move |index| {
        events.borrow_mut().push(index);
        weak.unwrap().set_show_download_quality(false);
    });
    ui.set_show_download_quality(true);
    window.take_snapshot()?;
    ui.set_download_quality_index(1);
    support::click(window, 762.0, 460.0);
    assert_eq!(choices.take(), [1]);
    ui.set_show_download_quality(true);
    window.take_snapshot()?;
    key(window, Key::Escape);
    assert_eq!(choices.take(), [-1]);
    Ok(())
}

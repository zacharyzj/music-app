mod support;

use music_app_ui::{AppWindow, LocalPlaylistKind, Row};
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
    for (w, h, x, y) in [(1240, 820, 370.0, 210.0), (720, 480, 310.0, 196.0)] {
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
        capture(window, &format!("track-menu-{w}"))?;
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "details".to_owned())]);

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
        capture(window, &format!("track-menu-playlists-{w}"))?;
        key(window, Key::Return);
        assert_eq!(additions.take(), [(71, 1)]);
        assert!(actions.borrow().is_empty());

        let mut unavailable = rows.row_data(71).unwrap();
        unavailable.disabled = true;
        rows.set_row_data(71, unavailable);
        right_click(window, x, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert_eq!(actions.take(), [(71, "details".to_owned())]);

        // No local playlists: the submenu explains where to create one and cannot write.
        ui.set_playlist_names(["加入播放队列".into()].into());
        right_click(window, x, y);
        advance(160);
        key(window, Key::DownArrow);
        key(window, Key::DownArrow);
        key(window, Key::RightArrow);
        key(window, Key::DownArrow);
        key(window, Key::Return);
        assert!(additions.borrow().is_empty());
        key(window, Key::Escape);
        key(window, Key::Escape);
        let mut non_track = rows.row_data(71).unwrap();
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

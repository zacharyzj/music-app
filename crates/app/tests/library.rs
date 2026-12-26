mod support;
use music_app_ui::{AppWindow, LocalPlaylistKind, Nav, PlaylistAction};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, PhysicalSize};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[test]
fn empty_views_offer_actions_that_match_the_current_page() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.set_sources(["本地音乐".into()].into());
    ui.set_nav(
        ["歌曲", "专辑", "歌手", "喜欢的歌曲", "本地歌单"]
            .map(|title| Nav {
                title: title.into(),
            })
            .into(),
    );
    ui.set_status("0 项".into());
    ui.set_playlist_filter_sources(["全部来源".into(), "仅看无源".into()].into());
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    let action = Rc::new(Cell::new(None));
    let log = action.clone();
    ui.on_manage_playlist(move |edit| log.set(Some(edit)));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    ui.on_action(move |op| log.borrow_mut().push(op.to_string()));
    let resets = Rc::new(Cell::new(0));
    let count = resets.clone();
    ui.on_playlist_filter_changed(move || count.set(count.get() + 1));
    let capture = |name: &str| -> anyhow::Result<()> {
        window.take_snapshot()?;
        advance(180);
        let frame = window.take_snapshot()?;
        if let Some(dir) = std::env::var_os("MUSIC_API_LIBRARY_CAPTURE_DIR") {
            image::save_buffer(
                std::path::PathBuf::from(dir).join(format!("{name}.png")),
                frame.as_bytes(),
                frame.width(),
                frame.height(),
                image::ColorType::Rgba8,
            )?;
        }
        Ok(())
    };
    for (w, h, x, primary_y, filter_y) in [
        (1240, 820, 723., 515., 480.),
        (720, 480, 448., 315., 294.),
        (390, 844, 195., 526., 504.),
    ] {
        ui.set_mobile_platform(w < 720);
        window.set_size(PhysicalSize::new(w, h));
        ui.set_dark(w != 720);
        ui.set_heading("本地音乐".into());
        ui.set_nav_index(0);
        ui.set_local_playlist_kind(LocalPlaylistKind::None);
        ui.set_playlist_overview(false);
        capture(&format!("library-{w}"))?;
        support::click(window, x, primary_y);
        assert_eq!(actions.take(), ["add-folder"], "library at {w}");
        ui.set_nav_index(4);
        ui.set_playlist_overview(true);
        ui.set_heading("本地歌单".into());
        capture(&format!("playlists-{w}"))?;
        support::click(window, x, primary_y);
        assert_eq!(
            action.take(),
            Some(PlaylistAction::Create),
            "playlists at {w}"
        );
        ui.set_playlist_overview(false);
        ui.set_local_playlist_kind(LocalPlaylistKind::Custom);
        ui.set_heading("周末".into());
        ui.set_playlist_query("未找到".into());
        ui.set_playlist_filter_index(1);
        capture(&format!("filtered-{w}"))?;
        support::click(window, x, filter_y);
        assert_eq!(resets.take(), 1, "reset at {w}");
        assert!(ui.get_playlist_query().is_empty());
        assert_eq!(ui.get_playlist_filter_index(), 0);
        ui.set_local_playlist_kind(LocalPlaylistKind::None);
        ui.set_heading("本地音乐".into());
        ui.set_page_error("音乐库暂时不可用".into());
        capture(&format!("error-{w}"))?;
        support::click(window, x, primary_y - if w == 1240 { 21. } else { 10. });
        assert_eq!(actions.take(), ["retry-page"], "retry at {w}");
        ui.set_page_error("".into());
    }
    Ok(())
}

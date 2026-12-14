mod support;
use music_app_ui::{AppWindow, Nav, Row};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, VecModel};
use std::{cell::RefCell, rc::Rc};

#[test]
fn video_grid_actions_paging_and_return() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.set_sources(["本地音乐".into(), "哔哩哔哩".into()].into());
    ui.set_source_index(1);
    ui.set_video_feed(true);
    ui.set_home_page(true);
    ui.set_heading("为你推荐".into());
    ui.set_nav(
        Rc::new(VecModel::from(
            ["为你推荐", "追番", "追剧", "收藏", "音乐"]
                .map(|name| Nav { title: name.into() })
                .to_vec(),
        ))
        .into(),
    );
    ui.set_more(true);
    ui.set_next_label("加载更多".into());
    let rows = Rc::new(VecModel::from(
        (0..32)
            .map(|i| Row {
                kind: if i == 1 { "browse" } else { "track" }.into(),
                title: if i == 1 {
                    "城市漫游 · 第二季".into()
                } else {
                    format!("{i} · 从山里到海边，记录旅途中的每一个瞬间").into()
                },
                subtitle: if i == 1 {
                    "更新至第 12 集 · 上次看到第 5 集"
                } else {
                    "旅行日记"
                }
                .into(),
                duration: "13:07".into(),
                show_video: i != 1,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    let log = Rc::new(RefCell::new(Vec::new()));
    let events = log.clone();
    ui.on_row_action(move |i, action| events.borrow_mut().push((i, action.to_string())));
    let events = log.clone();
    ui.on_action(move |action| events.borrow_mut().push((-1, action.to_string())));
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    for (w, h, x, y, x2) in [
        (1240, 820, 280., 186., 526.),
        (411, 885, 60., 255., 241.),
        (720, 480, 241., 169., 483.),
    ] {
        ui.set_mobile_platform(w < 600);
        ui.set_rows(Default::default());
        window.set_size(PhysicalSize::new(w, h));
        advance(150);
        window.take_snapshot()?;
        ui.set_rows(rows.clone().into());
        advance(150);
        let snapshot = window.take_snapshot()?;
        if let Some(dir) = std::env::var_os("MUSIC_API_VIDEO_CAPTURE_DIR") {
            image::save_buffer(
                std::path::PathBuf::from(dir).join(format!("feed-{w}.png")),
                snapshot.as_bytes(),
                snapshot.width(),
                snapshot.height(),
                image::ColorType::Rgba8,
            )?;
        }
        let click = |x, y| {
            log.borrow_mut().clear();
            support::click(window, x, y);
            advance(160);
            log.borrow().last().cloned()
        };
        assert_eq!(click(x, y), Some((0, "watch".into())), "video at {w}");
        assert_eq!(click(x2, y), Some((1, "open".into())), "folder at {w}");
        if w == 1240 {
            assert_eq!(click(385., 313.), Some((0, "open".into())));
            assert_eq!(click(418., 313.), Some((0, "video".into())));
            assert_eq!(click(450., 313.), Some((0, "add".into())));
        } else if w == 411 {
            assert_eq!(click(154., 368.), Some((0, "open".into())));
            assert_eq!(click(186., 368.), Some((0, "add".into())));
        }
        let scroll = |delta_y| -> anyhow::Result<()> {
            window.dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(x, y),
                delta_x: 0.,
                delta_y,
            });
            advance(400);
            window.take_snapshot()?;
            Ok(())
        };
        scroll(-450.)?;
        let watched = click(x, y);
        assert!(
            watched.as_ref().is_some_and(|(i, _)| *i > 1),
            "scroll at {w}: {watched:?}"
        );
        ui.set_current_has_video(true);
        ui.set_show_lyrics(true);
        advance(150);
        window.take_snapshot()?;
        ui.set_show_lyrics(false);
        advance(150);
        window.take_snapshot()?;
        assert_eq!(click(x, y), watched, "returned to same card at {w}");
        log.borrow_mut().clear();
        scroll(-10000.)?;
        assert!(
            log.borrow().contains(&(-1, "more".into())),
            "auto-load at {w}"
        );
    }
    Ok(())
}

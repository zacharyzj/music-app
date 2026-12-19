mod support;
use music_app_ui::{AppWindow, Nav, Row, VideoChoice};
use slint::platform::{Key, PointerEventButton, WindowEvent};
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
            ["为你推荐", "追番", "追剧", "收藏", "播放历史", "音乐"]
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
                video_menu: if i == 1 { "标记状态" } else { "收藏" }.into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    let log = Rc::new(RefCell::new(Vec::new()));
    let events = log.clone();
    ui.on_row_action(move |i, action| events.borrow_mut().push((i, action.to_string())));
    let events = log.clone();
    ui.on_action(move |action| events.borrow_mut().push((-1, action.to_string())));
    let events = log.clone();
    ui.on_open_video_menu(move |i| events.borrow_mut().push((i, "menu".into())));
    let events = log.clone();
    ui.on_choose_video_menu(move |i| events.borrow_mut().push((i, "choice".into())));
    let events = log.clone();
    ui.on_page_tab(move |i| events.borrow_mut().push((i, "tab".into())));
    ui.show()?;
    let window = ui.window();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    let capture = |name: &str| -> anyhow::Result<()> {
        advance(150);
        let frame = window.take_snapshot()?;
        if let Some(dir) = std::env::var_os("MUSIC_API_VIDEO_CAPTURE_DIR") {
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
    for (w, h, x, y, x2, dots, season_dots, title_y) in [
        (1240, 820, 280., 186., 526., 449., 700., 270.),
        (411, 885, 60., 255., 241., 183., 383., 325.),
        (720, 480, 241., 169., 483., 424., 688., 266.),
    ] {
        ui.set_mobile_platform(w < 600);
        ui.set_rows(Default::default());
        window.set_size(PhysicalSize::new(w, h));
        advance(150);
        window.take_snapshot()?;
        ui.set_rows(rows.clone().into());
        capture(&format!("feed-{w}"))?;
        let click = |x, y| {
            log.borrow_mut().clear();
            support::click(window, x, y);
            advance(160);
            log.borrow().last().cloned()
        };
        assert_eq!(click(x, y), Some((0, "watch".into())), "video at {w}");
        assert_eq!(click(x2, y), Some((1, "open".into())), "season at {w}");
        assert_eq!(click(x2, title_y), Some((1, "open".into())), "title at {w}");
        if w == 1240 {
            log.borrow_mut().clear();
            let position = LogicalPosition::new(x2, y);
            let button = PointerEventButton::Right;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(*log.borrow(), [(1, "menu".into())]);
        }
        assert_eq!(
            click(dots, title_y),
            Some((0, "menu".into())),
            "favorite at {w}"
        );
        assert_eq!(
            click(season_dots, title_y),
            Some((1, "menu".into())),
            "season menu at {w}"
        );
        assert_eq!(log.borrow().len(), 1, "menu must not also open the season");
        ui.set_video_choices(
            Rc::new(VecModel::from(
                ["标记为想看", "标记为看过", "取消追剧"]
                    .map(|title| VideoChoice {
                        title: title.into(),
                        selected: false,
                    })
                    .to_vec(),
            ))
            .into(),
        );
        ui.set_show_video_menu(true);
        capture(&format!("season-menu-{w}"))?;
        assert_eq!(
            click(season_dots - 95., title_y + 48.),
            Some((0, "choice".into())),
            "first choice at {w}"
        );
        assert_eq!(click(x, y), Some((-1, "choice".into())), "dismiss at {w}");
        ui.set_show_video_menu(false);
        advance(150);
        window.take_snapshot()?;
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
        ui.set_current_video_menu("标记状态".into());
        ui.set_video_menu_title("城市漫游 · 第二季".into());
        ui.set_video_choices(
            Rc::new(VecModel::from(
                ["标记为想看", "标记为在看", "标记为看过", "取消追剧"]
                    .map(|title| VideoChoice {
                        title: title.into(),
                        selected: title == "标记为在看",
                    })
                    .to_vec(),
            ))
            .into(),
        );
        advance(150);
        window.take_snapshot()?;
        if w == 411 {
            assert_eq!(click(260., 75.), Some((-1, "menu".into())));
        } else if w == 720 {
            assert_eq!(click(570., 32.), Some((-1, "menu".into())));
        }
        ui.set_show_video_menu(true);
        capture(&format!("video-menu-{w}"))?;
        let center = (w as f32 / 2., h as f32 / 2.);
        assert_eq!(click(center.0, center.1 - 4.), None);
        assert_eq!(click(center.0, center.1 + 40.), Some((2, "choice".into())));
        ui.set_show_video_menu(false);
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
    ui.set_home_page(false);
    ui.set_nav_index(1);
    ui.set_heading("我的追番".into());
    ui.set_page_tabs(
        Rc::new(VecModel::from(
            ["全部", "想看", "在看", "看过"]
                .map(|title| Nav {
                    title: title.into(),
                })
                .to_vec(),
        ))
        .into(),
    );
    ui.set_page_tab_index(2);
    ui.set_rows(Default::default());
    ui.set_more(false);
    ui.set_mobile_platform(true);
    window.set_size(PhysicalSize::new(411, 885));
    capture("video-tabs")?;
    for i in 0..4 {
        log.borrow_mut().clear();
        support::click(window, 25. + 56. * i as f32, 218.);
        advance(150);
        assert_eq!(log.borrow().last().cloned(), Some((i, "tab".into())));
    }
    // A menu at the bottom edge opens above its button and stays inside the window.
    ui.set_rows(
        Rc::new(VecModel::from(
            (0..6)
                .map(|i| Row {
                    title: format!("城市漫游 · 第 {} 季", i + 1).into(),
                    kind: "browse".into(),
                    video_menu: "标记状态".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        ))
        .into(),
    );
    advance(150);
    window.take_snapshot()?;
    log.borrow_mut().clear();
    support::click(window, 183., 771.);
    assert_eq!(*log.borrow(), [(4, "menu".into())]);
    ui.set_video_choices(
        ["标记为想看", "标记为看过", "取消追番"]
            .map(|title| VideoChoice {
                title: title.into(),
                selected: false,
            })
            .into(),
    );
    ui.set_show_video_menu(true);
    capture("season-menu-above")?;
    support::click(window, 125., 722.);
    assert_eq!(log.borrow().last().cloned(), Some((2, "choice".into())));
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    assert_eq!(log.borrow().last().cloned(), Some((-1, "choice".into())));
    Ok(())
}

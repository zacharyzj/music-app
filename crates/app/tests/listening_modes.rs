mod support;
use music_app_ui::{AppWindow, CardGroup, Row};
use slint::{ComponentHandle, ModelRc, PhysicalSize, VecModel};
use std::{cell::RefCell, rc::Rc};

#[test]
fn compact_modes_and_exploration_cards_open_the_correct_rows_at_desktop_and_phone_sizes()
-> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.set_source_index(1);
    ui.set_heading("听歌模式".into());
    ui.set_cards(true);
    ui.set_rows(ModelRc::new(VecModel::from(
        (0..12)
            .map(|i| Row {
                title: if i < 8 {
                    format!("听歌模式 {i}")
                } else {
                    format!("探索电台 {i}")
                }
                .into(),
                kind: "browse".into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_card_groups(
        [
            CardGroup {
                title: "常用模式".into(),
                start: 0,
                count: 8,
                compact: true,
            },
            CardGroup {
                title: "探索更多新模式".into(),
                start: 8,
                count: 4,
                compact: false,
            },
        ]
        .into(),
    );
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    ui.on_row_action(move |i, action| log.borrow_mut().push((i, action.to_string())));
    ui.show()?;
    for (width, height) in [(1240, 820), (411, 890)] {
        ui.set_mobile_platform(width < 600);
        ui.window().set_size(PhysicalSize::new(width, height));
        advance(200);
        let snapshot = ui.window().take_snapshot()?;
        if let Some(dir) = std::env::var_os("MUSIC_API_MODES_CAPTURE_DIR") {
            image::save_buffer(
                std::path::PathBuf::from(dir).join(format!("listening-modes-{width}.png")),
                snapshot.as_bytes(),
                snapshot.width(),
                snapshot.height(),
                image::ColorType::Rgba8,
            )?;
        }
        // Scan actual hit targets across the content area, including the group boundary.
        events.borrow_mut().clear();
        for y in (120..(height - 130)).step_by(20) {
            for x in ((if width > 800 { 280 } else { 30 })..(width - 30)).step_by(30) {
                support::click(ui.window(), x as f32, y as f32);
            }
        }
        let selected = events.borrow();
        assert!(
            selected
                .iter()
                .any(|(i, action)| *i == 0 && action == "open"),
            "first mode at {width}"
        );
        assert!(
            selected
                .iter()
                .any(|(i, action)| *i == 7 && action == "open"),
            "last compact mode at {width}"
        );
        assert!(
            selected
                .iter()
                .any(|(i, action)| *i == 8 && action == "open"),
            "first exploration card at {width}"
        );
        assert!(selected.iter().all(|(i, _)| (0..12).contains(i)));
    }
    Ok(())
}

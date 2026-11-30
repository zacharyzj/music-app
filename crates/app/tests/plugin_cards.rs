mod support;

use music_app_ui::{AppWindow, CatalogRow, Theme};
use slint::{ComponentHandle, PhysicalSize};

#[test]
fn wrapped_permissions_move_the_next_install_button_down() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.set_mobile_platform(true);
    ui.set_show_catalog(true);
    ui.show()?;
    let window = ui.window();
    let accent = ui.global::<Theme>().get_accent().to_argb_u8();
    let button_positions = |permissions: &str| -> anyhow::Result<Vec<(i32, i32)>> {
        let row = CatalogRow {
            title: "Music source".into(),
            action_label: "Install".into(),
            can_install: true,
            ..Default::default()
        };
        ui.set_catalog_rows(
            [
                CatalogRow {
                    permissions: permissions.into(),
                    ..row.clone()
                },
                row,
            ]
            .into(),
        );
        let frame = window.take_snapshot()?;
        let mut buttons = Vec::new();
        let mut previous = false;
        for (y, line) in frame
            .as_slice()
            .chunks_exact(frame.width() as usize)
            .enumerate()
        {
            let mut matching = line
                .iter()
                .enumerate()
                .filter(|(_, p)| (p.r, p.g, p.b) == (accent.red, accent.green, accent.blue));
            let first = matching.next().map(|(x, _)| x);
            let last = matching.next_back().map(|(x, _)| x);
            let current = first.zip(last).filter(|(x, end)| end - x > 18);
            if let Some((x, end)) = current
                && !previous
            {
                buttons.push((((x + end) / 2) as i32, y as i32));
            }
            previous = current.is_some();
        }
        Ok(buttons)
    };
    for width in [320, 411] {
        window.set_size(PhysicalSize::new(width, 850));
        let short = button_positions("API · music.example")?;
        let long = button_positions(&"music.example.org, media.example.net, ".repeat(9))?;
        assert_eq!((short.len(), long.len()), (2, 2), "width {width}");
        assert!(long[1].1 > short[1].1 + 20, "width {width}");
        let selected = std::rc::Rc::new(std::cell::Cell::new(-1));
        let index = selected.clone();
        ui.on_catalog_action(move |value| index.set(value));
        support::click(window, long[1].0 as f32, (long[1].1 + 12) as f32);
        advance(180);
        assert_eq!(selected.get(), 1);
    }
    Ok(())
}

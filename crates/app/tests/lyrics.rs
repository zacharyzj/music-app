#[allow(dead_code)]
mod support;

use music_app_ui::{AppWindow, LyricRow, MiniPlayer};
use slint::{
    ComponentHandle, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer, VecModel, Window,
};

fn capture(window: &Window, name: &str) -> anyhow::Result<SharedPixelBuffer<Rgba8Pixel>> {
    let frame = window.take_snapshot()?;
    if let Some(dir) = std::env::var_os("MUSIC_API_LYRICS_CAPTURE_DIR") {
        image::RgbaImage::from_raw(frame.width(), frame.height(), frame.as_bytes().to_vec())
            .unwrap()
            .save(std::path::PathBuf::from(dir).join(format!("{name}.png")))?;
    }
    Ok(frame)
}

fn accent_pixels(frame: &SharedPixelBuffer<Rgba8Pixel>, area: [u32; 4]) -> Vec<(u32, u32)> {
    let [left, top, right, bottom] = area;
    let mut points = Vec::new();
    for y in top..bottom {
        for x in left..right {
            let byte = ((y * frame.width() + x) * 4) as usize;
            let pixel = &frame.as_bytes()[byte..byte + 3];
            // Small glyphs may have only antialiased pixels, never the exact fill color.
            if pixel[2].saturating_sub(pixel[0]) > 20 && pixel[2].saturating_sub(pixel[1]) > 35 {
                points.push((x, y));
            }
        }
    }
    points
}

#[test]
fn lyric_page_highlights_in_place_and_follows_forward_and_backward() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let ui = AppWindow::new()?;
    ui.show()?;
    ui.set_dark(true);
    ui.set_show_lyrics(true);
    ui.set_now_title("夜空中最亮的星".into());
    ui.set_now_artist("逃跑计划".into());
    let text = "我祈祷拥有一颗透明的心灵";
    ui.set_lyric_rows(ModelRc::new(VecModel::from(
        (0..40)
            .map(|i| LyricRow {
                text: if i % 2 == 0 {
                    text.into()
                } else {
                    "And the courage to believe, even when the world falls silent".into()
                },
                translation: if i % 2 == 0 {
                    "A heart that stays clear".into()
                } else {
                    "愿歌声陪你走过漫长的夜晚".into()
                },
            })
            .collect::<Vec<_>>(),
    )));
    for (width, height) in [(1240, 820), (720, 480)] {
        ui.window().set_size(PhysicalSize::new(width, height));
        for index in [0, 30, 2] {
            ui.set_lyric_index(index);
            ui.set_lyric_highlighted("我祈".into());
            ui.set_lyric_remaining("祷拥有一颗透明的心灵".into());
            for _ in 0..6 {
                advance(40);
                ui.window().take_snapshot()?;
            }
            let partial = capture(ui.window(), &format!("lyrics-{width}-{index}-partial"))?;
            let area = [
                if width >= 980 { 508 } else { 350 },
                140,
                width - 20,
                height - 105,
            ];
            let initial = accent_pixels(&partial, area);
            assert!(
                initial.len() > 20,
                "active lyric is not visible at {width}, line {index}"
            );
            let top = initial.iter().map(|(_, y)| *y).min().unwrap();
            let bottom = initial.iter().map(|(_, y)| *y).max().unwrap();
            assert!(
                top > area[1] && bottom + 10 < area[3],
                "active line must stay away from clipped edges"
            );
            ui.set_lyric_highlighted(text.into());
            ui.set_lyric_remaining("".into());
            advance(100);
            let full = capture(ui.window(), &format!("lyrics-{width}-{index}-full"))?;
            assert!(
                accent_pixels(&full, area).len() > initial.len() * 3,
                "highlight must advance across the line"
            );
        }
    }
    Ok(())
}

#[test]
fn mini_lyrics_advance_and_keep_the_sung_end_visible_in_both_styles() -> anyhow::Result<()> {
    let advance = support::test_clock()?;
    let mini = MiniPlayer::new()?;
    mini.show()?;
    mini.set_has_track(true);
    mini.set_song("夜空中最亮的星".into());
    mini.set_artist("逃跑计划".into());
    mini.set_lyric("我祈祷拥有一颗透明的心灵和流泪的眼睛".into());
    for embedded in [false, true] {
        for light in [false, true] {
            mini.set_embedded(embedded);
            mini.set_dark(!light);
            mini.set_taskbar_light(light);
            for width in [360, 420] {
                mini.window().set_size(PhysicalSize::new(width, 48));
                mini.set_lyric_highlighted("我".into());
                mini.set_lyric_remaining("祈祷拥有一颗透明的心灵和流泪的眼睛".into());
                advance(100);
                let partial = capture(
                    mini.window(),
                    &format!("mini-{embedded}-{light}-{width}-partial"),
                )?;
                let area = [60, 24, width - 150, 44];
                let count = accent_pixels(&partial, area).len();
                assert!(count > 2, "missing highlighted lyric in mini player");
                mini.set_lyric_highlighted(mini.get_lyric());
                mini.set_lyric_remaining("".into());
                advance(100);
                let full = capture(
                    mini.window(),
                    &format!("mini-{embedded}-{light}-{width}-full"),
                )?;
                assert!(
                    accent_pixels(&full, area).len() > count * 2,
                    "long lyric must scroll to the highlighted ending"
                );
            }
        }
    }
    Ok(())
}

use crate::{AppWindow, Library, MiniPlayer};
use anyhow::Result;
use serde_json::json;
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition};
use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
};
use winit::platform::windows::WindowExtWindows;

const ENABLED: &str = "mini-player-enabled";
const POSITION: &str = "mini-player-position";

fn clamp_position(
    position: PhysicalPosition,
    size: slint::PhysicalSize,
    work: [i32; 4],
) -> PhysicalPosition {
    PhysicalPosition::new(
        position
            .x
            .clamp(work[0], (work[2] - size.width as i32).max(work[0])),
        position
            .y
            .clamp(work[1], (work[3] - size.height as i32).max(work[1])),
    )
}

fn work_area(position: PhysicalPosition) -> Option<[i32; 4]> {
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: position.x,
                y: position.y,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let r = info.rcWork;
    Some([r.left, r.top, r.right, r.bottom])
}

fn show(mini: &MiniPlayer, ui: &AppWindow, root: &std::path::Path) -> Result<()> {
    let saved = Library::open(root)?.get(POSITION);
    let stored = saved["x"]
        .as_i64()
        .zip(saved["y"].as_i64())
        .and_then(|(x, y)| {
            Some(PhysicalPosition::new(
                x.try_into().ok()?,
                y.try_into().ok()?,
            ))
        });
    let anchor = stored.unwrap_or_else(|| {
        ui.window()
            .with_winit_window(|native| {
                native.current_monitor().map(|m| {
                    let p = m.position();
                    let s = m.size();
                    PhysicalPosition::new(p.x + s.width as i32 / 2, p.y + s.height as i32 / 2)
                })
            })
            .flatten()
            .unwrap_or_else(|| ui.window().position())
    });
    let work = work_area(anchor);
    let scale = ui.window().scale_factor();
    let size = slint::PhysicalSize::new((620.0 * scale) as u32, (72.0 * scale) as u32);
    let position = stored.unwrap_or_else(|| {
        work.map_or(anchor, |r| {
            PhysicalPosition::new(
                r[0] + (r[2] - r[0] - size.width as i32) / 2,
                r[3] - size.height as i32 - 12,
            )
        })
    });
    mini.window()
        .set_position(work.map_or(position, |r| clamp_position(position, size, r)));
    mini.show()?;
    mini.window().with_winit_window(|native| {
        native.set_skip_taskbar(true);
        native.set_resizable(false);
    });
    if let Some(work) = work {
        mini.window().set_position(clamp_position(
            mini.window().position(),
            mini.window().size(),
            work,
        ));
    }
    Ok(())
}

fn sync(mini: &MiniPlayer, ui: &AppWindow) {
    mini.set_dark(ui.get_dark());
    mini.set_song(ui.get_now_title());
    mini.set_artist(ui.get_now_artist());
    mini.set_lyric(ui.get_lyric());
    mini.set_cover(ui.get_now_cover());
    mini.set_playing(ui.get_playing());
    mini.set_has_track(ui.get_current_favorite() != crate::FavoriteState::NoTrack);
    mini.set_favorite(ui.get_current_favorite());
}

fn restore(ui: &AppWindow) {
    if ui.show().is_ok() {
        ui.window().set_minimized(false);
        ui.window()
            .with_winit_window(|native| native.focus_window());
    }
}

pub(super) fn install(ui: &AppWindow, db: &Library, root: PathBuf) -> Result<()> {
    let mini = MiniPlayer::new()?;
    sync(&mini, ui);
    ui.set_supports_mini_player(true);
    let enabled = Rc::new(Cell::new(db.get(ENABLED) == true));
    if enabled.get() {
        show(&mini, ui, &root)?;
    }
    ui.set_mini_player_enabled(enabled.get());

    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if weak.upgrade().is_some_and(|ui| !ui.get_close_to_tray()) {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });

    let weak = ui.as_weak();
    let wm = mini.as_weak();
    let state = enabled.clone();
    let location = root.clone();
    mini.on_action(move |action| {
        let Some(ui) = weak.upgrade() else { return };
        match action.as_str() {
            "restore" => restore(&ui),
            "close" => {
                state.set(false);
                ui.set_mini_player_enabled(false);
                if let Some(mini) = wm.upgrade() {
                    let _ = mini.hide();
                }
                if !ui.window().is_visible() && !ui.get_close_to_tray() {
                    restore(&ui);
                }
                if let Err(error) =
                    Library::open(&location).and_then(|db| db.set(ENABLED, json!(false)))
                {
                    ui.invoke_notify_row(error.to_string().into());
                }
            }
            "previous" | "pause" | "next" | "favorite-current" => ui.invoke_action(action),
            _ => {}
        }
    });

    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let wm = mini.as_weak();
    let state = enabled.clone();
    let location = root.clone();
    let last = Cell::new(None);
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            if !state.get() {
                return;
            }
            let (Some(ui), Some(mini)) = (weak.upgrade(), wm.upgrade()) else {
                return;
            };
            sync(&mini, &ui);
            let p = mini.window().position();
            if last.get() != Some(p)
                && Library::open(&location)
                    .and_then(|db| db.set(POSITION, json!({"x":p.x,"y":p.y})))
                    .is_ok()
            {
                last.set(Some(p));
            }
        },
    );

    let weak = ui.as_weak();
    ui.on_toggle_mini_player(move |on| {
        let _keep_timer = &timer;
        let Some(ui) = weak.upgrade() else { return };
        let apply = || -> Result<()> {
            if on {
                sync(&mini, &ui);
                show(&mini, &ui, &root)?;
            } else {
                mini.hide()?;
            }
            Library::open(&root)?.set(ENABLED, json!(on))?;
            enabled.set(on);
            ui.set_mini_player_enabled(on);
            Ok(())
        };
        if let Err(error) = apply() {
            ui.invoke_notify_row(format!("无法切换迷你播放条 · {error}").into());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_bar_position_is_clamped_inside_a_work_area_with_negative_coordinates() {
        let size = slint::PhysicalSize::new(620, 72);
        assert_eq!(
            clamp_position(
                PhysicalPosition::new(-4000, 3000),
                size,
                [-1440, -219, 0, 2341]
            ),
            PhysicalPosition::new(-1440, 2269)
        );
        assert_eq!(
            clamp_position(PhysicalPosition::new(1800, 1040), size, [0, 0, 1920, 1032]),
            PhysicalPosition::new(1300, 960)
        );
    }

    #[cfg(feature = "ui-smoke")]
    #[test]
    fn mini_bar_buttons_use_player_actions_and_disable_pending_favorites() -> Result<()> {
        use std::cell::RefCell;
        let _clock = crate::test_ui::test_clock()?;
        let mini = MiniPlayer::new()?;
        mini.show()?;
        mini.window().set_size(slint::PhysicalSize::new(620, 72));
        mini.set_song("夜空中最亮的星".into());
        mini.set_artist("逃跑计划".into());
        mini.set_lyric("我祈祷拥有一颗透明的心灵".into());
        mini.set_has_track(true);
        mini.set_playing(true);
        mini.set_favorite(crate::FavoriteState::Liked);
        let actions = Rc::new(RefCell::new(Vec::new()));
        let log = actions.clone();
        mini.on_action(move |a| log.borrow_mut().push(a.to_string()));
        for (dark, name) in [(true, "dark"), (false, "light")] {
            mini.set_dark(dark);
            let frame = mini.window().take_snapshot()?;
            if let Some(dir) = std::env::var_os("MUSIC_API_MINI_CAPTURE_DIR") {
                let p = PathBuf::from(dir).join(format!("mini-{name}.png"));
                image::RgbaImage::from_raw(
                    frame.width(),
                    frame.height(),
                    frame.as_bytes().to_vec(),
                )
                .unwrap()
                .save(p)?;
            }
        }
        for x in [436.0, 484.0, 532.0, 574.0] {
            crate::test_ui::click(mini.window(), x, 36.0);
        }
        assert_eq!(
            actions.take(),
            ["previous", "pause", "next", "favorite-current"]
        );
        mini.set_favorite(crate::FavoriteState::Adding);
        crate::test_ui::click(mini.window(), 574.0, 36.0);
        assert!(actions.borrow().is_empty());
        mini.set_has_track(false);
        crate::test_ui::click(mini.window(), 484.0, 36.0);
        assert!(actions.borrow().is_empty());
        crate::test_ui::click(mini.window(), 605.0, 15.0);
        assert_eq!(actions.take(), ["close"]);
        Ok(())
    }
}

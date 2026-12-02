use crate::{AppWindow, Library, MiniPlayer};
use anyhow::Result;
use serde_json::json;
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
};
use winit::platform::windows::WindowExtWindows;

#[cfg(test)]
mod native_tests;
mod taskbar;

const ENABLED: &str = "mini-player-enabled";
const POSITION: &str = "mini-player-position";
const STYLE: &str = "mini-player-style";
const TASKBAR_POSITIONS: &str = "mini-player-taskbar-positions";
pub(crate) const FLOATING_WIDTH: u32 = 420;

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

struct FloatingArea {
    bounds: [i32; 4],
    dpi: u32,
    bar: Option<taskbar::Rect>,
}

impl FloatingArea {
    fn size(&self) -> slint::PhysicalSize {
        slint::PhysicalSize::new(
            (FLOATING_WIDTH * self.dpi / 96).min((self.bounds[2] - self.bounds[0]).max(1) as u32),
            self.bar
                .map_or(48 * self.dpi / 96, |b| b.height().max(1) as u32),
        )
    }

    fn place(&self, position: PhysicalPosition) -> PhysicalPosition {
        let size = self.size();
        let mut p = clamp_position(position, size, self.bounds);
        if let Some(bar) = self.bar {
            let threshold = (12 * self.dpi / 96) as i32;
            if p.y < bar.0[3] + threshold && p.y + size.height as i32 > bar.0[1] - threshold {
                p.y = bar.0[1];
            }
        }
        clamp_position(p, size, self.bounds)
    }
}

fn floating_area(position: PhysicalPosition) -> Option<FloatingArea> {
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
    let r = info.rcMonitor;
    let (mut dpi, mut dpi_y) = (96, 96);
    unsafe {
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
    }
    let dpi = dpi.max(96);
    let bar = taskbar::monitor_bar(monitor).filter(|b| b.height() >= (28 * dpi / 96) as i32);
    Some(FloatingArea {
        bounds: [r.left, r.top, r.right, r.bottom],
        dpi,
        bar,
    })
}

pub(crate) fn floating_size(position: PhysicalPosition) -> Option<slint::PhysicalSize> {
    floating_area(position).map(|area| area.size())
}

pub(crate) fn round_floating(window: &slint::Window) {
    taskbar::round_floating(window);
}

pub(crate) fn present_embedded(window: &slint::Window) {
    let _ = taskbar::present(window);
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
    let area = floating_area(anchor);
    let dpi = area.as_ref().map_or(96, |a| a.dpi);
    let size = area.as_ref().map_or(
        slint::PhysicalSize::new(FLOATING_WIDTH, 48),
        FloatingArea::size,
    );
    let position = stored.unwrap_or_else(|| {
        area.as_ref().map_or(anchor, |a| {
            let r = a.bounds;
            PhysicalPosition::new(
                r[0] + (r[2] - r[0] - size.width as i32) / 2,
                a.bar.map_or(r[3] - size.height as i32, |b| b.0[1]),
            )
        })
    });
    let position = area.as_ref().map_or(position, |a| a.place(position));
    taskbar::move_to(mini.window(), position);
    taskbar::raise_floating(mini.window());
    mini.show()?;
    mini.window().with_winit_window(|native| {
        native.set_skip_taskbar(true);
        native.set_resizable(false);
    });
    taskbar::sync_size(mini.window(), dpi, size.width as i32, size.height as i32);
    mini.window().set_size(size);
    // Winit's outer-position setter is asynchronous. Reuse the intended
    // desktop position instead of clamping the previous taskbar coordinates.
    taskbar::move_to(mini.window(), position);
    taskbar::raise_floating(mini.window());
    round_floating(mini.window());
    Ok(())
}

fn sync(mini: &MiniPlayer, ui: &AppWindow) {
    mini.set_dark(ui.get_dark());
    mini.set_song(ui.get_now_title());
    mini.set_artist(ui.get_now_artist());
    mini.set_lyric(ui.get_lyric());
    mini.set_lyric_highlighted(ui.get_lyric_highlighted());
    mini.set_lyric_remaining(ui.get_lyric_remaining());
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

struct Bar {
    mini: MiniPlayer,
    root: PathBuf,
    enabled: Cell<bool>,
    embedded: Cell<bool>,
    drag: Rc<crate::window_behavior::drag::DragState>,
    host: RefCell<Option<taskbar::Host>>,
    last: Cell<Option<PhysicalPosition>>,
    timer: slint::Timer,
}

impl Bar {
    fn save_position(&self) -> Result<()> {
        if self.mini.get_embedded() || !self.mini.window().is_visible() || self.drag.is_dragging() {
            return Ok(());
        }
        let p = self.mini.window().position();
        if self.last.get() != Some(p) {
            Library::open(&self.root)?.set(POSITION, json!({"x":p.x,"y":p.y}))?;
            self.last.set(Some(p));
        }
        Ok(())
    }

    fn apply(&self, ui: &AppWindow) -> Result<()> {
        self.save_position()?;
        taskbar::detach(self.mini.window());
        self.mini.hide()?;
        self.drag.suspend(self.embedded.get());
        self.mini.set_embedded(self.embedded.get());
        self.host.replace(None);
        ui.set_mini_player_enabled(self.enabled.get());
        ui.set_mini_player_style(i32::from(self.embedded.get()));
        if self.enabled.get() {
            sync(&self.mini, ui);
            if self.embedded.get() {
                let mut host = taskbar::Host::new();
                host.positions =
                    serde_json::from_value(Library::open(&self.root)?.get(TASKBAR_POSITIONS))
                        .unwrap_or_default();
                self.host.replace(Some(host));
            } else {
                show(&self.mini, ui, &self.root)?;
            }
            self.update(ui);
        } else {
            ui.set_mini_player_status("选择样式后开启播放条".into());
        }
        Ok(())
    }

    fn update(&self, ui: &AppWindow) {
        if !self.enabled.get() {
            return;
        }
        sync(&self.mini, ui);
        if let Some(host) = self.host.borrow_mut().as_mut() {
            match host.update(&self.mini, ui) {
                Ok(()) => {
                    ui.set_mini_player_status("按住左侧把手或歌曲区域调整空位，位置自动保存".into())
                }
                Err(error) => {
                    let _ = self.mini.hide();
                    ui.set_mini_player_status(error.to_string().into());
                }
            }
        } else if !self.drag.is_dragging() {
            let p = self.mini.window().position();
            let current = self.mini.window().size();
            let center = PhysicalPosition::new(
                p.x + current.width as i32 / 2,
                p.y + current.height as i32 / 2,
            );
            if let Some(area) = floating_area(center) {
                let size = area.size();
                taskbar::sync_size(
                    self.mini.window(),
                    area.dpi,
                    size.width as i32,
                    size.height as i32,
                );
                self.mini.window().with_winit_window(|native| {
                    let expected = winit::dpi::PhysicalSize::new(size.width, size.height);
                    if native.inner_size() != expected {
                        let _ = native.request_inner_size(expected);
                    }
                });
                let clamped = area.place(p);
                if clamped != p {
                    taskbar::move_to(self.mini.window(), clamped);
                }
            }
            taskbar::raise_floating(self.mini.window());
            let _ = self.save_position();
            ui.set_mini_player_status("可拖动覆盖任务栏，高度随屏幕任务栏调整".into());
        }
    }

    fn close(&self, ui: &AppWindow) {
        self.enabled.set(false);
        if let Err(error) = self
            .apply(ui)
            .and_then(|_| Library::open(&self.root)?.set(ENABLED, json!(false)))
        {
            ui.invoke_notify_row(error.to_string().into());
        }
        if !ui.window().is_visible() && !ui.get_close_to_tray() {
            restore(ui);
        }
    }
}

pub(super) fn install(ui: &AppWindow, db: &Library, root: PathBuf) -> Result<()> {
    let mini = MiniPlayer::new()?;
    let drag = crate::window_behavior::install_bar(&mini);
    let bar = Rc::new(Bar {
        mini,
        root,
        drag,
        enabled: Cell::new(db.get(ENABLED) == true),
        embedded: Cell::new(db.get(STYLE) == "taskbar"),
        host: RefCell::new(None),
        last: Cell::new(None),
        timer: slint::Timer::default(),
    });
    ui.set_supports_mini_player(true);
    bar.apply(ui)?;

    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if weak.upgrade().is_some_and(|ui| !ui.get_close_to_tray()) {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });
    let weak = ui.as_weak();
    let state = Rc::downgrade(&bar);
    bar.mini.on_action(move |action| {
        let (Some(ui), Some(bar)) = (weak.upgrade(), state.upgrade()) else {
            return;
        };
        match action.as_str() {
            "restore" => restore(&ui),
            "close" => bar.close(&ui),
            "previous" | "pause" | "next" | "favorite-current" => ui.invoke_action(action),
            _ => {}
        }
    });
    let weak = ui.as_weak();
    let state = Rc::downgrade(&bar);
    bar.mini.on_taskbar_drag(move |down, press_x| {
        let (Some(ui), Some(bar)) = (weak.upgrade(), state.upgrade()) else {
            return;
        };
        // End with one final placement before releasing the drag anchor.
        if !down {
            bar.update(&ui);
        }
        if let Some(host) = bar.host.borrow_mut().as_mut() {
            host.drag(&bar.mini, down, press_x);
            if !down
                && let Err(error) = Library::open(&bar.root)
                    .and_then(|db| db.set(TASKBAR_POSITIONS, json!(host.positions)))
            {
                ui.invoke_notify_row(format!("无法保存播放条位置 · {error}").into());
            }
        }
    });
    let weak = ui.as_weak();
    let state = Rc::downgrade(&bar);
    bar.mini.on_taskbar_drag_moved(move || {
        if let (Some(ui), Some(bar)) = (weak.upgrade(), state.upgrade()) {
            bar.update(&ui);
        }
    });
    let weak = ui.as_weak();
    let state = Rc::downgrade(&bar);
    bar.mini.window().on_close_requested(move || {
        if let (Some(ui), Some(bar)) = (weak.upgrade(), state.upgrade()) {
            bar.close(&ui);
        }
        slint::CloseRequestResponse::HideWindow
    });
    let weak = ui.as_weak();
    let state = Rc::downgrade(&bar);
    bar.timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            if let (Some(ui), Some(bar)) = (weak.upgrade(), state.upgrade()) {
                bar.update(&ui);
            }
        },
    );
    let weak = ui.as_weak();
    let state = bar.clone();
    ui.on_toggle_mini_player(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        state.enabled.set(on);
        if let Err(error) = state
            .apply(&ui)
            .and_then(|_| Library::open(&state.root)?.set(ENABLED, json!(on)))
        {
            ui.invoke_notify_row(format!("无法切换迷你播放条 · {error}").into());
        }
    });
    let weak = ui.as_weak();
    ui.on_select_mini_player_style(move |index| {
        if !(0..=1).contains(&index) {
            return;
        }
        let Some(ui) = weak.upgrade() else { return };
        bar.embedded.set(index == 1);
        if let Err(error) = bar.apply(&ui).and_then(|_| {
            Library::open(&bar.root)?.set(
                STYLE,
                json!(if index == 1 { "taskbar" } else { "floating" }),
            )
        }) {
            ui.invoke_notify_row(format!("无法切换播放条样式 · {error}").into());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_bar_overlays_the_taskbar_and_matches_its_physical_height() {
        for (bounds, dpi, bar) in [
            ([0, 0, 3840, 2160], 144, [0, 2088, 3840, 2160]),
            ([-1440, -219, 0, 2341], 96, [-1440, 2293, 0, 2341]),
            ([0, 0, 1920, 1080], 96, [0, 0, 1920, 40]),
        ] {
            let area = FloatingArea {
                bounds,
                dpi,
                bar: Some(taskbar::Rect(bar)),
            };
            assert_eq!(area.size().height as i32, bar[3] - bar[1]);
            let aligned = PhysicalPosition::new(bounds[0] + 30, bar[1]);
            assert_eq!(area.place(aligned), aligned);
            assert_eq!(
                area.place(PhysicalPosition::new(aligned.x, aligned.y + 6)),
                aligned
            );
        }
        let desktop = FloatingArea {
            bounds: [-1440, -219, 0, 2341],
            dpi: 96,
            bar: None,
        };
        assert_eq!(desktop.size(), slint::PhysicalSize::new(FLOATING_WIDTH, 48));
        assert_eq!(
            desktop.place(PhysicalPosition::new(-1200, 300)),
            PhysicalPosition::new(-1200, 300)
        );
    }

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
        let clock = crate::test_ui::test_clock()?;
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
        let pixel = |frame: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, x: u32, y: u32| {
            let offset = ((y * frame.width() + x) * 4) as usize;
            <[u8; 4]>::try_from(&frame.as_bytes()[offset..offset + 4]).unwrap()
        };
        mini.set_has_track(true);
        mini.set_favorite(crate::FavoriteState::Liked);
        for embedded in [false, true] {
            mini.set_embedded(embedded);
            mini.window().set_size(slint::PhysicalSize::new(500, 48));
            mini.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
            let idle = mini.window().take_snapshot()?;
            let background = pixel(&idle, 250, 42);
            // Invisible tools keep their layout space; only play/pause has a filled disc.
            for (x, y) in [(15, 24), (485, 15), (343, 12), (415, 12), (449, 12)] {
                assert_eq!(pixel(&idle, x, y), background);
            }
            let play_background = pixel(&idle, 390, 12);
            assert_ne!(play_background, background);
            for x in [100.0, 390.0] {
                mini.window()
                    .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                        position: slint::LogicalPosition::new(x, 24.0),
                    });
                let hover = mini.window().take_snapshot()?;
                assert_ne!(pixel(&hover, 15, 24), background);
                assert_ne!(pixel(&hover, 485, 15), background);
                assert_eq!(pixel(&hover, 390, 12), play_background);
                for x in [343, 415, 449] {
                    assert_eq!(pixel(&hover, x, 12), background);
                }
                if let Some(dir) = std::env::var_os("MUSIC_API_MINI_CAPTURE_DIR") {
                    for (state, frame) in [("idle", &idle), ("hover", &hover)] {
                        let style = if embedded { "taskbar" } else { "floating" };
                        image::RgbaImage::from_raw(
                            frame.width(),
                            frame.height(),
                            frame.as_bytes().to_vec(),
                        )
                        .unwrap()
                        .save(PathBuf::from(&dir).join(format!("mini-{style}-{state}.png")))?;
                    }
                }
            }
            mini.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
            assert_eq!(idle.as_bytes(), mini.window().take_snapshot()?.as_bytes());
        }
        mini.set_embedded(true);
        let drag_events = Rc::new(RefCell::new(Vec::new()));
        let events = drag_events.clone();
        mini.on_taskbar_drag(move |down, press_x| events.borrow_mut().push((down, press_x)));
        let drag_moves = Rc::new(std::cell::Cell::new(0u32));
        let moves = drag_moves.clone();
        mini.on_taskbar_drag_moved(move || moves.set(moves.get() + 1));
        mini.window().set_size(slint::PhysicalSize::new(500, 48));
        let drag = |from: (f32, f32), to: (f32, f32), steps: u32| {
            let point = |t: f32| {
                slint::LogicalPosition::new(
                    from.0 + (to.0 - from.0) * t,
                    from.1 + (to.1 - from.1) * t,
                )
            };
            let button = slint::platform::PointerEventButton::Left;
            mini.window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                    position: point(0.0),
                });
            mini.window()
                .dispatch_event(slint::platform::WindowEvent::PointerPressed {
                    position: point(0.0),
                    button,
                });
            for step in 1..=steps {
                mini.window()
                    .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                        position: point(step as f32 / steps as f32),
                    });
            }
            mini.window()
                .dispatch_event(slint::platform::WindowEvent::PointerReleased {
                    position: point(1.0),
                    button,
                });
        };
        clock(600);
        crate::test_ui::click(mini.window(), 100.0, 24.0);
        assert!(
            drag_events.borrow().is_empty(),
            "clicking the song text must not start a taskbar drag"
        );
        assert_eq!(drag_moves.get(), 0);
        clock(600);
        drag((100.0, 24.0), (102.0, 24.0), 4);
        assert!(
            drag_events.borrow().is_empty(),
            "small pointer jitter must not start a taskbar drag"
        );
        assert_eq!(drag_moves.get(), 0);
        clock(600);
        crate::test_ui::click(mini.window(), 100.0, 24.0);
        clock(100);
        drag((100.0, 24.0), (150.0, 24.0), 1);
        assert_eq!(*drag_events.borrow(), [(true, 100.0), (false, 0.0)]);
        assert_eq!(
            drag_moves.get(),
            1,
            "the threshold-crossing move must place the bar"
        );
        assert!(
            actions.borrow().is_empty(),
            "click then drag must not restore"
        );
        clock(600);
        drag_events.borrow_mut().clear();
        crate::test_ui::click(mini.window(), 15.0, 24.0);
        assert_eq!(*drag_events.borrow(), [(true, 15.0), (false, 0.0)]);
        mini.set_embedded(false);
        mini.window().set_size(slint::PhysicalSize::new(500, 48));
        clock(600);
        drag_events.borrow_mut().clear();
        drag((100.0, 24.0), (180.0, 24.0), 4);
        assert!(
            drag_events.borrow().is_empty(),
            "floating bars keep text dragging disabled"
        );
        mini.set_embedded(true);
        mini.set_has_track(true);
        mini.set_favorite(crate::FavoriteState::Liked);
        for width in [500, 360, 260] {
            mini.window().set_size(slint::PhysicalSize::new(width, 48));
            let frame = mini.window().take_snapshot()?;
            assert_eq!(
                frame.as_bytes()[3],
                0,
                "embedded background must be transparent"
            );
            if let Some(dir) = std::env::var_os("MUSIC_API_MINI_CAPTURE_DIR") {
                image::RgbaImage::from_raw(
                    frame.width(),
                    frame.height(),
                    frame.as_bytes().to_vec(),
                )
                .unwrap()
                .save(PathBuf::from(dir).join(format!("mini-taskbar-{width}.png")))?;
            }
            for x in [354.0, 390.0, 426.0, 460.0] {
                crate::test_ui::click(mini.window(), x - (500 - width) as f32, 24.0);
            }
            assert_eq!(
                actions.take(),
                ["previous", "pause", "next", "favorite-current"]
            );
        }
        mini.window().set_size(slint::PhysicalSize::new(500, 48));
        clock(600);
        crate::test_ui::click(mini.window(), 100.0, 24.0);
        assert!(actions.borrow().is_empty(), "a single click stays inert");
        crate::test_ui::click(mini.window(), 100.0, 24.0);
        assert_eq!(actions.take(), ["restore"]);
        Ok(())
    }
}

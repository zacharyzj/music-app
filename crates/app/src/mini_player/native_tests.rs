use super::*;
use crate::window_behavior::drag;
use anyhow::{Context, ensure};
use slint::winit_030::winit::platform::windows::{
    EventLoopBuilderExtWindows, MonitorHandleExtWindows,
};
use windows_sys::Win32::{
    Foundation::RECT,
    UI::WindowsAndMessaging::{
        GWL_STYLE, GetParent, GetWindowLongPtrW, GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER,
        SendMessageW, SetWindowPos, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOVING, WS_CHILD,
    },
};

// Capture only the test window's on-screen rectangle. An off-screen Slint
// snapshot can pass even when Explorer's compositor hides the child surface.
fn capture_visible_bar(mini: &MiniPlayer, state: &str) -> Result<()> {
    use windows_sys::Win32::{
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
            CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY,
            SelectObject,
        },
        UI::WindowsAndMessaging::WindowFromPoint,
    };
    let handle = taskbar::hwnd(mini.window()).context("missing visible HWND")?;
    let mut rect = RECT::default();
    ensure!(unsafe { GetWindowRect(handle, &mut rect) } != 0);
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let pixels = unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateDIBSection(
            screen,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        ensure!(
            !bitmap.is_null() && !bits.is_null(),
            "cannot allocate screen capture"
        );
        let old = SelectObject(dc, bitmap);
        let copied = BitBlt(
            dc,
            0,
            0,
            width,
            height,
            screen,
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        );
        let mut bytes =
            std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize).to_vec();
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        ensure!(copied != 0, "cannot capture visible test window");
        for pixel in bytes.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        bytes
    };
    if let Some(dir) = std::env::var_os("MUSIC_API_MINI_CAPTURE_DIR") {
        image::RgbaImage::from_raw(width as u32, height as u32, pixels.clone())
            .unwrap()
            .save(PathBuf::from(dir).join(format!(
                "mini-visible-{}-{state}.png",
                if mini.get_embedded() {
                    "taskbar"
                } else {
                    "floating"
                }
            )))?;
    }
    let scale = mini.window().scale_factor();
    let logical_width = width as f32 / scale;
    for (name, x, y) in [
        (
            "play gap",
            logical_width - 110.0,
            height as f32 / scale / 2.0,
        ),
        ("play padding", logical_width - 122.0, 12.0),
        ("favorite padding", logical_width - 51.0, 12.0),
        ("drag handle", 15.0, height as f32 / scale / 2.0),
        ("close", logical_width - 15.0, 15.0),
    ] {
        let hit = unsafe {
            WindowFromPoint(POINT {
                x: rect.left + (x * scale) as i32,
                y: rect.top + (y * scale) as i32,
            })
        };
        if hit != handle {
            let mut pid = 0;
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                    hit, &mut pid,
                );
            }
            eprintln!("covering window process id={pid}");
        }
        ensure!(
            hit == handle,
            "{name} hit {hit:?} instead of test bar {handle:?}"
        );
    }
    let expected = mini.window().take_snapshot()?;
    let mut matched = 0;
    let mut compared = 0;
    for y in (6..height - 6).step_by(6) {
        for x in (6..width - 6).step_by(6) {
            let i = ((y * width + x) * 4) as usize;
            if mini.get_embedded() && expected.as_bytes()[i + 3] != 255 {
                continue;
            }
            compared += 1;
            if pixels[i..i + 3] == expected.as_bytes()[i..i + 3] {
                matched += 1;
            }
        }
    }
    ensure!(
        compared > 20 && matched * 100 >= compared * 95,
        "visible pixels differ from the rendered bar: {matched}/{compared}"
    );
    if mini.get_embedded() {
        ensure!(
            expected.as_bytes()[3] == 0,
            "taskbar background is not transparent"
        );
    } else {
        use windows_sys::Win32::Graphics::Gdi::{
            CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion,
        };
        unsafe {
            let region = CreateRectRgn(0, 0, 0, 0);
            let found = GetWindowRgn(handle, region);
            let corner = PtInRegion(region, 0, 0);
            let centre = PtInRegion(region, width / 2, height / 2);
            DeleteObject(region);
            ensure!(
                found != 0 && corner == 0 && centre != 0,
                "floating window is not rounded"
            );
        }
    }
    println!("visible desktop pixels and mouse hit target match the rendered bar");
    Ok(())
}

#[test]
#[ignore = "uses the real taskbar and monitors with an isolated hidden window; no playback or account"]
fn embedded_parent_and_cross_monitor_drag_keep_native_and_rendered_geometry_in_sync() -> Result<()>
{
    let mut builder = winit::event_loop::EventLoop::with_user_event();
    builder.with_any_thread(true);
    let inspect = std::env::var_os("MUSIC_API_MINI_INSPECT").is_some();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_event_loop_builder(builder)
        .with_winit_window_attributes_hook(move |a| a.with_visible(inspect).with_active(false))
        .select()?;
    let ui = AppWindow::new()?;
    let mini = MiniPlayer::new()?;
    mini.set_song("跨屏播放条".into());
    mini.set_artist("尺寸与操作验证".into());
    mini.set_lyric("让旋律慢慢流淌在此刻，让旋律慢慢流淌在此刻".into());
    mini.set_lyric_highlighted("让旋律慢慢".into());
    mini.set_lyric_remaining("流淌在此刻，让旋律慢慢流淌在此刻".into());
    mini.set_has_track(true);
    mini.set_playing(true);
    mini.set_favorite(crate::FavoriteState::Liked);
    let state = crate::window_behavior::install_bar(&mini);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    mini.on_action(move |action| log.borrow_mut().push(action.to_string()));
    ui.show()?;
    mini.show()?;
    if inspect {
        ui.hide()?;
    }
    let mut monitors = Vec::<drag::Monitor>::new();
    let mut initial = PhysicalPosition::default();
    let outcome = Rc::new(RefCell::new(None));
    let result = outcome.clone();
    let wm = mini.as_weak();
    let wu = ui.as_weak();
    let timer = slint::Timer::default();
    let mut step = 0;
    let mut expected: Option<(drag::Rect, u32)> = None;
    let mut host = None;
    let mut wait = 0;
    let mut inspection_ticks = 0;
    let mut startup_ticks = 0;
    let mut drag_checked = false;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(150),
        move || {
            let check = (|| -> Result<bool> {
                let mini = wm.upgrade().context("mini was destroyed")?;
                let ui = wu.upgrade().context("main was destroyed")?;
                let handle = taskbar::hwnd(mini.window()).context("missing HWND")?;
                if monitors.is_empty() {
                    monitors = mini
                        .window()
                        .with_winit_window(|w| {
                            w.available_monitors()
                                .filter_map(|m| unsafe { drag::monitor_info(m.hmonitor() as _) })
                                .collect()
                        })
                        .context("missing native window")?;
                    ensure!(!monitors.is_empty(), "no native monitors");
                    for m in &monitors {
                        println!("native monitor: {:?}, dpi={}", m.bounds, m.dpi);
                    }
                    let source = monitors[0];
                    initial = PhysicalPosition::new(source.work.left + 40, source.work.top + 40);
                    mini.window().set_position(initial);
                    taskbar::sync_size(
                        mini.window(),
                        source.dpi,
                        (FLOATING_WIDTH * source.dpi / 96) as i32,
                        (48 * source.dpi / 96) as i32,
                    );
                    mini.window().set_size(slint::PhysicalSize::new(
                        FLOATING_WIDTH * source.dpi / 96,
                        48 * source.dpi / 96,
                    ));
                    mini.window().with_winit_window(|w| state.attach(w));
                    return Ok(false);
                }
                let source = monitors[0];
                if let Some((rect, dpi)) = expected.take() {
                    let mut actual = RECT::default();
                    ensure!(unsafe { GetWindowRect(handle, &mut actual) } != 0);
                    ensure!(
                        drag::Rect::from(actual) == rect,
                        "step {step}: actual {:?}, expected {rect:?}",
                        drag::Rect::from(actual)
                    );
                    ensure!(
                        (mini.window().scale_factor() - dpi as f32 / 96.0).abs() < 0.001,
                        "step {step}: wrong Slint DPI"
                    );
                    let frame = mini.window().take_snapshot()?;
                    ensure!(
                        frame.width() == rect.width as u32 && frame.height() == rect.height as u32,
                        "step {step}: renderer {}x{}, expected {}x{}",
                        frame.width(),
                        frame.height(),
                        rect.width,
                        rect.height
                    );
                    if let Some(dir) = std::env::var_os("MUSIC_API_MINI_CAPTURE_DIR") {
                        image::RgbaImage::from_raw(
                            frame.width(),
                            frame.height(),
                            frame.as_bytes().to_vec(),
                        )
                        .unwrap()
                        .save(PathBuf::from(dir).join(format!("mini-native-{step}.png")))?;
                    }
                }
                match step {
                    0 => {
                        if inspect && startup_ticks < 20 {
                            startup_ticks += 1;
                            return Ok(false);
                        }
                        if inspect {
                            // Real mouse position is not changed by this test. Keep
                            // synthetic cross-monitor messages in the hidden run.
                            step = 7;
                            return Ok(false);
                        }
                        state.input.set(Some((
                            POINT {
                                x: initial.x + (FLOATING_WIDTH / 2 * source.dpi / 96) as i32,
                                y: initial.y + (18 * source.dpi / 96) as i32,
                            },
                            source,
                        )));
                        unsafe {
                            SendMessageW(handle, WM_ENTERSIZEMOVE, 0, 0);
                        }
                    }
                    1..=6 => {
                        let m = monitors[step % monitors.len()];
                        let cursor = POINT {
                            x: m.work.left + m.work.width / 2,
                            y: m.work.top + 90,
                        };
                        state.input.set(Some((cursor, m)));
                        let mut proposed = RECT::default();
                        unsafe {
                            GetWindowRect(handle, &mut proposed);
                            SendMessageW(
                                handle,
                                WM_MOVING,
                                0,
                                (&mut proposed as *mut RECT) as isize,
                            );
                            SetWindowPos(
                                handle,
                                std::ptr::null_mut(),
                                proposed.left,
                                proposed.top,
                                proposed.right - proposed.left,
                                proposed.bottom - proposed.top,
                                SWP_NOACTIVATE | SWP_NOZORDER,
                            );
                        }
                        let width = (FLOATING_WIDTH * m.dpi / 96) as i32;
                        let height = floating_size(PhysicalPosition::new(cursor.x, cursor.y))
                            .unwrap()
                            .height as i32;
                        expected = Some((
                            drag::Rect {
                                left: cursor.x - width / 2,
                                top: cursor.y - (18 * m.dpi / 96) as i32,
                                width,
                                height,
                            },
                            m.dpi,
                        ));
                    }
                    7 => {
                        unsafe {
                            SendMessageW(handle, WM_EXITSIZEMOVE, 0, 0);
                        }
                        mini.hide()?;
                        state.suspend(true);
                        mini.set_embedded(true);
                        host = Some(taskbar::Host::new());
                    }
                    8 => {
                        match host.as_mut().unwrap().update(&mini, &ui) {
                            Ok(()) => {}
                            Err(e) if e.to_string().contains("等待") && wait < 100 => {
                                wait += 1;
                                return Ok(false);
                            }
                            Err(e) => return Err(e),
                        }
                        let parent = unsafe { GetParent(handle) };
                        ensure!(
                            !parent.is_null(),
                            "bar must be an actual child of the taskbar"
                        );
                        ensure!(
                            unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32 & WS_CHILD != 0
                        );
                        let (mut outer, mut inner) = (RECT::default(), RECT::default());
                        unsafe {
                            GetWindowRect(parent, &mut outer);
                            GetWindowRect(handle, &mut inner);
                        }
                        ensure!(
                            inner.left >= outer.left
                                && inner.top >= outer.top
                                && inner.right <= outer.right
                                && inner.bottom <= outer.bottom,
                            "embedded bar is outside the taskbar"
                        );
                        println!(
                            "actual taskbar child: x={}, y={}, width={}, height={}, scale={}",
                            inner.left,
                            inner.top,
                            inner.right - inner.left,
                            inner.bottom - inner.top,
                            mini.window().scale_factor()
                        );
                        let scale = mini.window().scale_factor();
                        expected = Some((drag::Rect::from(inner), (scale * 96.0).round() as u32));
                        mini.window()
                            .dispatch_event(slint::platform::WindowEvent::PointerExited);
                    }
                    9 => {
                        if inspect && inspection_ticks < 10 {
                            host.as_mut().unwrap().update(&mini, &ui)?;
                            inspection_ticks += 1;
                            return Ok(false);
                        }
                        if inspect {
                            capture_visible_bar(
                                &mini,
                                if drag_checked {
                                    "dragged"
                                } else if inspection_ticks == 10 {
                                    "idle"
                                } else {
                                    "hover"
                                },
                            )?;
                            if inspection_ticks == 10 {
                                // Repaint and scroll a long lyric on the real transparent surface.
                                mini.set_lyric_highlighted(mini.get_lyric());
                                mini.set_lyric_remaining("".into());
                                host.as_mut().unwrap().update(&mini, &ui)?;
                                mini.window().dispatch_event(
                                    slint::platform::WindowEvent::PointerMoved {
                                        position: slint::LogicalPosition::new(100.0, 24.0),
                                    },
                                );
                                inspection_ticks += 1;
                                return Ok(false);
                            }
                        }
                        if !drag_checked {
                            let host = host.as_mut().unwrap();
                            let mut before = RECT::default();
                            unsafe {
                                GetWindowRect(handle, &mut before);
                            }
                            host.input = Some(POINT {
                                x: before.left + 50,
                                y: before.top + 20,
                            });
                            host.drag(&mini, true);
                            host.input = Some(POINT {
                                x: before.left + 80 + 50,
                                y: before.top + 20,
                            });
                            host.update(&mini, &ui)?;
                            host.drag(&mini, false);
                            let mut after = RECT::default();
                            unsafe {
                                GetWindowRect(handle, &mut after);
                            }
                            ensure!(before.left != after.left, "taskbar drag did not move");
                            let dir = tempfile::tempdir()?;
                            let db = Library::open(dir.path())?;
                            db.set(TASKBAR_POSITIONS, json!(host.positions))?;
                            host.positions = serde_json::from_value(db.get(TASKBAR_POSITIONS))?;
                            host.input = None;
                            host.update(&mini, &ui)?;
                            expected = Some((
                                drag::Rect::from(after),
                                (mini.window().scale_factor() * 96.0) as u32,
                            ));
                            drag_checked = true;
                            return Ok(false);
                        }
                        let width =
                            mini.window().size().width as f32 / mini.window().scale_factor();
                        let height =
                            mini.window().size().height as f32 / mini.window().scale_factor();
                        for offset in [146.0, 110.0, 74.0, 40.0] {
                            let position =
                                slint::LogicalPosition::new(width - offset, height / 2.0);
                            mini.window().dispatch_event(
                                slint::platform::WindowEvent::PointerPressed {
                                    position,
                                    button: slint::platform::PointerEventButton::Left,
                                },
                            );
                            mini.window().dispatch_event(
                                slint::platform::WindowEvent::PointerReleased {
                                    position,
                                    button: slint::platform::PointerEventButton::Left,
                                },
                            );
                        }
                        ensure!(
                            *actions.borrow() == ["previous", "pause", "next", "favorite-current"]
                        );
                        taskbar::detach(mini.window());
                        mini.hide()?;
                        ensure!(
                            unsafe { GetParent(handle) }.is_null(),
                            "floating style retained taskbar parent"
                        );
                        ensure!(
                            unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32 & WS_CHILD == 0
                        );
                        mini.set_embedded(false);
                        state.suspend(false);
                        let dir = tempfile::tempdir()?;
                        let db = Library::open(dir.path())?;
                        let area = floating_area(initial).unwrap();
                        let over_taskbar = PhysicalPosition::new(
                            initial.x,
                            area.bar.map_or(initial.y, |b| b.0[1] + 6),
                        );
                        db.set(POSITION, json!({"x":over_taskbar.x,"y":over_taskbar.y}))?;
                        show(&mini, &ui, dir.path())?;
                        mini.window()
                            .dispatch_event(slint::platform::WindowEvent::PointerExited);
                        let aligned = area.place(over_taskbar);
                        expected = Some((
                            drag::Rect {
                                left: aligned.x,
                                top: aligned.y,
                                width: (FLOATING_WIDTH * source.dpi / 96) as i32,
                                height: floating_size(initial).unwrap().height as i32,
                            },
                            source.dpi,
                        ));
                    }
                    _ => {
                        if inspect {
                            capture_visible_bar(
                                &mini,
                                if inspection_ticks == 11 {
                                    "idle"
                                } else {
                                    "hover"
                                },
                            )?;
                            if inspection_ticks == 11 {
                                mini.window().dispatch_event(
                                    slint::platform::WindowEvent::PointerMoved {
                                        position: slint::LogicalPosition::new(100.0, 24.0),
                                    },
                                );
                                inspection_ticks += 1;
                                return Ok(false);
                            }
                        }
                        return Ok(true);
                    }
                }
                step += 1;
                Ok(false)
            })();
            if !matches!(check, Ok(false)) {
                if let Some(mini) = wm.upgrade() {
                    let _ = mini.hide();
                    taskbar::detach(mini.window());
                }
                *result.borrow_mut() = Some(check.map(|_| ()));
                let _ = slint::quit_event_loop();
            }
        },
    );
    slint::run_event_loop_until_quit()?;
    outcome
        .borrow_mut()
        .take()
        .context("native regression did not finish")?
}

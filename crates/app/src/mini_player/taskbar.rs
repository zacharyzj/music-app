//! Host our own window inside Explorer's taskbar, using its unoccupied space.

use anyhow::{Context, Result, ensure};
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::Duration,
};
use windows::Win32::{
    Foundation::HWND as ComHwnd,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
        UIA_EditControlTypeId, UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId,
        UIA_TabItemControlTypeId,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, CreateRectRgn, CreateRoundRectRgn, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, EqualRgn, GetMonitorInfoW, GetWindowRgn, HMONITOR,
        MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow, SelectObject, SetWindowRgn,
    },
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    UI::{
        HiDpi::{AreDpiAwarenessContextsEqual, GetDpiForWindow, GetWindowDpiAwarenessContext},
        WindowsAndMessaging::{
            EnumChildWindows, EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetCursorPos,
            GetParent, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HWND_TOP,
            HWND_TOPMOST, IsWindow, IsWindowVisible, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos, ULW_ALPHA,
            UpdateLayeredWindow, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE,
            WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE, WS_OVERLAPPEDWINDOW, WS_POPUP,
        },
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rect(pub [i32; 4]);

impl Rect {
    pub fn width(self) -> i32 {
        self.0[2] - self.0[0]
    }
    pub fn height(self) -> i32 {
        self.0[3] - self.0[1]
    }
}

#[derive(Clone, Debug)]
struct Taskbar {
    hwnd: usize,
    monitor: usize,
    rect: Rect,
    dpi: u32,
    device: String,
    spaces: Vec<Rect>,
    light: bool,
}

// Taskbar controls are excluded before choosing a gap. Never move or resize
// Explorer's buttons: a full taskbar simply has no place for an embedded bar.
fn available_spaces(bar: Rect, occupied: &[Rect], dpi: u32) -> Vec<Rect> {
    let scale = dpi as f64 / 96.0;
    let margin = (6.0 * scale).round() as i32;
    let minimum = (260.0 * scale).round() as i32;
    if bar.height() > bar.width() || bar.height() < (28.0 * scale) as i32 {
        return Vec::new();
    }
    let mut intervals: Vec<_> = occupied
        .iter()
        .filter(|r| r.0[1] < bar.0[3] && r.0[3] > bar.0[1] && r.width() > 0)
        .map(|r| {
            (
                (r.0[0] - margin).max(bar.0[0]),
                (r.0[2] + margin).min(bar.0[2]),
            )
        })
        .filter(|(left, right)| left < right)
        .collect();
    intervals.sort_unstable();
    intervals.push((bar.0[2] - margin, bar.0[2]));
    let mut left = bar.0[0] + margin;
    let mut spaces = Vec::new();
    for (start, end) in intervals {
        if start - left >= minimum {
            spaces.push(Rect([left, bar.0[1], start, bar.0[3]]));
        }
        left = left.max(end);
    }
    spaces
}

fn choose_space(spaces: &[Rect], dpi: u32, preferred: Option<i32>) -> Option<Rect> {
    let desired = (360 * dpi / 96) as i32;
    spaces
        .iter()
        .map(|gap| {
            let width = gap.width().min(desired);
            let left = preferred
                .unwrap_or(gap.0[0])
                .clamp(gap.0[0], gap.0[2] - width);
            Rect([left, gap.0[1], left + width, gap.0[3]])
        })
        .min_by_key(|r| match preferred {
            Some(x) => (i64::from(r.0[0]) - i64::from(x)).abs(),
            None => -i64::from(r.width()),
        })
}

fn taskbar_handles() -> Vec<usize> {
    let mut handles = Vec::new();
    unsafe {
        EnumWindows(
            Some(enum_taskbars),
            (&mut handles as *mut Vec<usize>) as isize,
        );
    }
    handles
}

// Only a cheap HWND/rectangle query; no UI Automation on the drag/event-loop thread.
pub(super) fn monitor_bar(monitor: HMONITOR) -> Option<Rect> {
    taskbar_handles().into_iter().find_map(|handle| {
        let mut r = RECT::default();
        unsafe {
            if MonitorFromWindow(handle as HWND, MONITOR_DEFAULTTONEAREST) != monitor
                || GetWindowRect(handle as HWND, &mut r) == 0
            {
                return None;
            }
        }
        (r.right - r.left > r.bottom - r.top).then_some(Rect([r.left, r.top, r.right, r.bottom]))
    })
}

fn monitor_device(monitor: HMONITOR) -> String {
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) } == 0 {
        return String::new();
    }
    let len = info
        .szDevice
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(info.szDevice.len());
    String::from_utf16_lossy(&info.szDevice[..len])
}

unsafe extern "system" fn other_taskbar_children(hwnd: HWND, param: LPARAM) -> i32 {
    // Exclude other embedded tools even when they have no accessible buttons.
    let (parent, occupied) = unsafe { &mut *(param as *mut (HWND, Vec<Rect>)) };
    let (mut pid, mut parent_pid, mut rect) = (0, 0, RECT::default());
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        GetWindowThreadProcessId(*parent, &mut parent_pid);
        if GetParent(hwnd) == *parent
            && pid != parent_pid
            && pid != std::process::id()
            && IsWindowVisible(hwnd) != 0
            && GetWindowRect(hwnd, &mut rect) != 0
        {
            occupied.push(Rect([rect.left, rect.top, rect.right, rect.bottom]));
        }
    }
    1
}

unsafe extern "system" fn enum_taskbars(hwnd: HWND, param: LPARAM) -> i32 {
    let mut name = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    let name = String::from_utf16_lossy(&name[..len.max(0) as usize]);
    if matches!(name.as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        // SAFETY: EnumWindows is synchronous and param borrows this Vec.
        unsafe { &mut *(param as *mut Vec<usize>) }.push(hwnd as usize);
    }
    1
}

fn read_layout(automation: &IUIAutomation) -> Result<Vec<Taskbar>> {
    let handles = taskbar_handles();
    let mut light = 0u32;
    let mut bytes = std::mem::size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows_sys::w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut light as *mut u32).cast(),
            &mut bytes,
        );
    }
    let condition = unsafe { automation.CreateTrueCondition()? };
    handles
        .into_iter()
        .map(|handle| -> Result<Taskbar> {
            let hwnd = handle as HWND;
            let mut r = RECT::default();
            ensure!(unsafe { GetWindowRect(hwnd, &mut r) } != 0, "任务栏已关闭");
            let rect = Rect([r.left, r.top, r.right, r.bottom]);
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
            let root = unsafe { automation.ElementFromHandle(ComHwnd(hwnd))? };
            let elements = unsafe { root.FindAll(TreeScope_Descendants, &condition)? };
            let mut occupied = Vec::new();
            for i in 0..unsafe { elements.Length()? } {
                let e = unsafe { elements.GetElement(i)? };
                let kind = unsafe { e.CurrentControlType()? };
                if ![
                    UIA_ButtonControlTypeId,
                    UIA_EditControlTypeId,
                    UIA_ListItemControlTypeId,
                    UIA_MenuItemControlTypeId,
                    UIA_TabItemControlTypeId,
                ]
                .contains(&kind)
                    || unsafe { e.CurrentProcessId()? } == std::process::id() as i32
                    || unsafe { e.CurrentIsOffscreen()? }.as_bool()
                {
                    continue;
                }
                let r = unsafe { e.CurrentBoundingRectangle()? };
                occupied.push(Rect([r.left, r.top, r.right, r.bottom]));
            }
            let mut children = (hwnd, occupied);
            unsafe {
                EnumChildWindows(
                    hwnd,
                    Some(other_taskbar_children),
                    (&mut children as *mut (HWND, Vec<Rect>)) as isize,
                );
            }
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            Ok(Taskbar {
                hwnd: handle,
                monitor: monitor as usize,
                rect,
                dpi,
                device: monitor_device(monitor),
                spaces: available_spaces(rect, &children.1, dpi),
                light: light != 0,
            })
        })
        .collect()
}

pub(super) struct Host {
    replies: Receiver<Result<Vec<Taskbar>, String>>,
    stop: Arc<AtomicBool>,
    bars: Vec<Taskbar>,
    error: Option<String>,
    rejected_parent: Option<(usize, String)>,
    pub positions: BTreeMap<String, f64>,
    drag: Option<i32>,
    #[cfg(test)]
    pub input: Option<POINT>,
}

impl Host {
    pub fn new() -> Self {
        let (tx, replies) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                return;
            }
            {
                let automation: windows::core::Result<IUIAutomation> =
                    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) };
                while !stopped.load(Ordering::Relaxed) {
                    let layout = automation
                        .as_ref()
                        .map_err(|e| anyhow::anyhow!("{e}"))
                        .and_then(read_layout)
                        .map_err(|e| e.to_string());
                    if matches!(
                        tx.try_send(layout),
                        Err(mpsc::TrySendError::Disconnected(_))
                    ) {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            unsafe {
                CoUninitialize();
            }
        });
        Self {
            replies,
            stop,
            bars: Vec::new(),
            error: None,
            rejected_parent: None,
            positions: BTreeMap::new(),
            drag: None,
            #[cfg(test)]
            input: None,
        }
    }

    pub fn drag(&mut self, mini: &crate::MiniPlayer, down: bool, press_x: f32) {
        self.drag = down.then(|| (press_x * mini.window().scale_factor()).round() as i32);
    }

    fn cursor(&self) -> Option<POINT> {
        #[cfg(test)]
        if self.input.is_some() {
            return self.input;
        }
        let mut p = POINT::default();
        (unsafe { GetCursorPos(&mut p) } != 0).then_some(p)
    }

    pub fn update(&mut self, mini: &crate::MiniPlayer, ui: &crate::AppWindow) -> Result<()> {
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                Ok(bars) => {
                    self.bars = bars;
                    self.error = None;
                }
                Err(error) => {
                    self.bars.clear();
                    self.error = Some(error);
                }
            }
        }
        ensure!(self.error.is_none(), "无法读取任务栏布局，可切换桌面悬浮");
        let monitor = hwnd(ui.window())
            .map(|h| unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) } as usize);
        let bar = self
            .bars
            .iter()
            .find(|bar| Some(bar.monitor) == monitor)
            .or_else(|| self.bars.first())
            .context("正在等待可用任务栏…")?;
        ensure!(
            unsafe { IsWindow(bar.hwnd as HWND) } != 0,
            "正在等待任务栏恢复…"
        );
        if let Some((target, error)) = &self.rejected_parent {
            if *target == bar.hwnd {
                anyhow::bail!("{error}");
            }
            self.rejected_parent = None;
        }
        let mut preferred = self
            .positions
            .get(&bar.device)
            .filter(|v| v.is_finite())
            .map(|v| {
                bar.rect.0[0] + (v.clamp(0.0, 1.0) * f64::from(bar.rect.width())).round() as i32
            });
        if let Some(offset) = self.drag
            && let Some(p) = self.cursor()
        {
            preferred = Some(p.x - offset);
        }
        let target = choose_space(&bar.spaces, bar.dpi, preferred)
            .context("任务栏空间不足，播放条已收起；可切换桌面悬浮")?;
        mini.set_taskbar_light(bar.light);
        if self.drag.is_some() {
            self.positions.insert(
                bar.device.clone(),
                f64::from(target.0[0] - bar.rect.0[0]) / f64::from(bar.rect.width()),
            );
        }
        if !mini.window().is_visible() {
            move_to(mini.window(), slint::PhysicalPosition::new(-32000, -32000));
            mini.show()?;
        }
        let handle = hwnd(mini.window()).context("无法创建播放条窗口")?;
        if let Err(error) = parent(handle, bar.hwnd as HWND) {
            // The timer continues checking Explorer, but showing the window on every
            // failed reparent attempt flashes a separate button in the taskbar.
            self.rejected_parent = Some((bar.hwnd, error.to_string()));
            return Err(error);
        }
        let x = target.0[0] - bar.rect.0[0];
        let y = target.0[1] - bar.rect.0[1];
        // SetWindowPos uses parent-client coordinates for this actual child HWND.
        let mut actual = RECT::default();
        unsafe {
            GetWindowRect(handle, &mut actual);
        }
        // Explorer can raise its XAML surface without changing our geometry.
        // Restore sibling order even when the rectangle is unchanged.
        let moved = [actual.left, actual.top, actual.right, actual.bottom] != target.0;
        {
            ensure!(
                unsafe {
                    SetWindowPos(
                        handle,
                        HWND_TOP,
                        x,
                        y,
                        target.width(),
                        target.height(),
                        SWP_NOACTIVATE
                            | SWP_SHOWWINDOW
                            | if moved { 0 } else { SWP_NOMOVE | SWP_NOSIZE },
                    )
                } != 0,
                "无法调整任务栏播放条的位置"
            );
        }
        sync_size(mini.window(), bar.dpi, target.width(), target.height());
        if moved {
            mini.window().set_size(slint::PhysicalSize::new(
                target.width() as u32,
                target.height() as u32,
            ));
            mini.window().request_redraw();
        }
        present(mini.window())?;
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(super) fn hwnd(window: &slint::Window) -> Option<HWND> {
    window
        .with_winit_window(|native| match native.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
            _ => None,
        })
        .flatten()
}

fn parent(handle: HWND, target: HWND) -> Result<()> {
    let style = unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32;
    let ex = unsafe { GetWindowLongPtrW(handle, GWL_EXSTYLE) } as u32;
    let child_style = (style & !(WS_POPUP | WS_OVERLAPPEDWINDOW)) | WS_CHILD | WS_CLIPSIBLINGS;
    let child_ex = (ex & !(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE))
        | WS_EX_TOOLWINDOW
        | WS_EX_LAYERED;
    let same_parent = unsafe { GetParent(handle) } == target;
    if same_parent && style == child_style && ex == child_ex {
        return Ok(());
    }
    // Mixing awareness modes can reset the whole child process. Refuse that
    // configuration instead of changing the main player's DPI awareness.
    ensure!(
        unsafe {
            AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(handle),
                GetWindowDpiAwarenessContext(target),
            )
        } != 0,
        "任务栏 DPI 模式不兼容，请选择桌面悬浮"
    );
    unsafe {
        SetWindowLongPtrW(handle, GWL_STYLE, child_style as isize);
    }
    if !same_parent {
        unsafe { SetParent(handle, target) };
        let error = std::io::Error::last_os_error();
        if unsafe { GetParent(handle) } != target {
            unsafe { SetWindowLongPtrW(handle, GWL_STYLE, style as isize) };
            anyhow::bail!("无法嵌入任务栏：{error}，可切换桌面悬浮");
        }
    }
    unsafe {
        // Supply per-pixel alpha ourselves; normal GDI child painting is hidden
        // by Explorer's XAML surface. Do not mix this with color-key attributes.
        SetWindowLongPtrW(handle, GWL_EXSTYLE, child_ex as isize);
        SetWindowRgn(handle, std::ptr::null_mut(), 1);
        SetWindowPos(
            handle,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
    Ok(())
}

pub(super) fn detach(window: &slint::Window) {
    let Some(handle) = hwnd(window) else { return };
    let style = unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32;
    if style & WS_CHILD == 0 && unsafe { GetParent(handle) }.is_null() {
        return;
    }
    unsafe {
        SetWindowLongPtrW(handle, GWL_STYLE, ((style & !WS_POPUP) | WS_CHILD) as isize);
        SetParent(handle, std::ptr::null_mut());
        let ex = GetWindowLongPtrW(handle, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(handle, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as isize);
        SetWindowLongPtrW(handle, GWL_STYLE, ((style & !WS_CHILD) | WS_POPUP) as isize);
        SetWindowPos(
            handle,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

pub(super) fn move_to(window: &slint::Window, position: slint::PhysicalPosition) {
    if let Some(handle) = hwnd(window) {
        unsafe {
            SetWindowPos(
                handle,
                std::ptr::null_mut(),
                position.x,
                position.y,
                0,
                0,
                SWP_NOSIZE
                    | SWP_NOACTIVATE
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
            );
        }
    } else {
        window.set_position(position);
    }
}

pub(super) fn raise_floating(window: &slint::Window) {
    if let Some(h) = hwnd(window) {
        unsafe {
            SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

pub(super) fn round_floating(window: &slint::Window) {
    let Some(handle) = hwnd(window) else { return };
    unsafe {
        // winit retains its top-level flags while the HWND is reparented.
        // Region changes must not resurrect a native caption on this frameless bar.
        let style = GetWindowLongPtrW(handle, GWL_STYLE) as u32;
        let popup = (style & !(WS_CHILD | WS_OVERLAPPEDWINDOW)) | WS_POPUP;
        if style != popup {
            SetWindowLongPtrW(handle, GWL_STYLE, popup as isize);
            SetWindowPos(
                handle,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        let mut rect = RECT::default();
        if GetWindowRect(handle, &mut rect) == 0 {
            return;
        }
        let diameter = (24 * GetDpiForWindow(handle).max(96) / 96) as i32;
        let rounded = CreateRoundRectRgn(
            0,
            0,
            rect.right - rect.left + 1,
            rect.bottom - rect.top + 1,
            diameter,
            diameter,
        );
        if rounded.is_null() {
            return;
        }
        let current = CreateRectRgn(0, 0, 0, 0);
        let same = GetWindowRgn(handle, current) != 0 && EqualRgn(current, rounded) != 0;
        DeleteObject(current);
        // SetWindowRgn owns the new region on success.
        if same || SetWindowRgn(handle, rounded, 1) == 0 {
            DeleteObject(rounded);
        }
    }
}

pub(super) fn present(window: &slint::Window) -> Result<()> {
    let Some(handle) = hwnd(window) else {
        return Ok(());
    };
    if unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32 & WS_CHILD == 0 {
        return Ok(());
    }
    let mut native_rect = RECT::default();
    unsafe {
        GetWindowRect(handle, &mut native_rect);
    }
    // The backend's size cache is updated by its queued native Resized event.
    // Presenting an old-sized snapshot here would resize the child back again
    // and prevent that event from ever catching up.
    if window.size()
        != slint::PhysicalSize::new(
            (native_rect.right - native_rect.left) as u32,
            (native_rect.bottom - native_rect.top) as u32,
        )
    {
        return Ok(());
    }
    let frame = window.take_snapshot()?;
    // Applying pending Slint properties while rendering may restore winit's
    // cached top-level style. Reassert the actual child surface afterwards.
    let owner = unsafe { GetParent(handle) };
    if owner.is_null() {
        return Ok(());
    }
    parent(handle, owner)?;
    let (width, height) = (frame.width(), frame.height());
    if width == 0 || height == 0 {
        return Ok(());
    }
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: -(height as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    };
    // Keep the bitmap scoped to one frame; Windows copies it into the compositor.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        ensure!(!dc.is_null(), "无法创建播放条绘制表面");
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            anyhow::bail!("无法创建播放条位图");
        }
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, (width * height * 4) as usize);
        for (dst, src) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(frame.as_bytes().as_chunks::<4>().0)
        {
            let alpha = u16::from(src[3]);
            *dst = [
                ((u16::from(src[2]) * alpha + 127) / 255) as u8,
                ((u16::from(src[1]) * alpha + 127) / 255) as u8,
                ((u16::from(src[0]) * alpha + 127) / 255) as u8,
                // Zero-alpha pixels in layered windows pass mouse input through.
                // Keep the full transparent bar hit-testable, including hidden
                // hover controls and the gaps inside playback/favorite icons.
                src[3].max(1),
            ];
        }
        let old = SelectObject(dc, bitmap);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE {
            cx: width as i32,
            cy: height as i32,
        };
        let mut location = RECT::default();
        GetWindowRect(handle, &mut location);
        let mut parent_rect = RECT::default();
        GetWindowRect(owner, &mut parent_rect);
        let destination = POINT {
            x: location.left - parent_rect.left,
            y: location.top - parent_rect.top,
        };
        let mut updated = UpdateLayeredWindow(
            handle,
            std::ptr::null_mut(),
            &destination,
            &size,
            dc,
            &POINT::default(),
            0,
            &blend,
            ULW_ALPHA,
        );
        // A GDI redirection surface from the previous style rejects the first
        // per-pixel update (87). Reset it once, without invalidating every frame.
        if updated == 0 && std::io::Error::last_os_error().raw_os_error() == Some(87) {
            let ex = GetWindowLongPtrW(handle, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(handle, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as isize);
            SetWindowLongPtrW(handle, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as isize);
            updated = UpdateLayeredWindow(
                handle,
                std::ptr::null_mut(),
                &destination,
                &size,
                dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            );
        }
        let error = std::io::Error::last_os_error();
        #[cfg(test)]
        if updated == 0 {
            eprintln!(
                "layered update: ex={:x}, style={:x}, size={width}x{height}",
                GetWindowLongPtrW(handle, GWL_EXSTYLE),
                GetWindowLongPtrW(handle, GWL_STYLE)
            );
        }
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        ensure!(updated != 0, "无法绘制透明播放条：{error}");
    }
    Ok(())
}

pub(super) fn sync_size(window: &slint::Window, dpi: u32, width: i32, height: i32) {
    let scale_factor = dpi as f32 / 96.0;
    if (window.scale_factor() - scale_factor).abs() > f32::EPSILON {
        let _ =
            window.dispatch_event_with_result(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor,
            });
    }
    let size = slint::PhysicalSize::new(width.max(1) as u32, height.max(1) as u32);
    if window.size() != size {
        let _ = window.dispatch_event_with_result(slint::platform::WindowEvent::Resized {
            size: size.to_logical(scale_factor),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_gaps_exclude_buttons_and_fit_each_monitors_dpi() {
        let bar = Rect([0, 2088, 3840, 2160]);
        let blocked = [
            Rect([1391, 2088, 2449, 2160]),
            Rect([3531, 2088, 3840, 2160]),
        ];
        assert_eq!(
            choose_space(&available_spaces(bar, &blocked, 144), 144, None),
            Some(Rect([9, 2088, 549, 2160]))
        );
        let portrait = Rect([-1440, 2293, 0, 2341]);
        let occupied = [Rect([-900, 2293, -100, 2341])];
        assert_eq!(
            choose_space(&available_spaces(portrait, &occupied, 96), 96, None),
            Some(Rect([-1434, 2293, -1074, 2341]))
        );
        assert!(available_spaces(bar, &[bar], 144).is_empty());
        assert!(available_spaces(Rect([0, 0, 72, 2160]), &[], 144).is_empty());
    }

    #[test]
    fn dragged_position_can_use_every_gap_without_covering_controls() {
        let bar = Rect([0, 2088, 3840, 2160]);
        let blocked = [
            Rect([1391, 2088, 2449, 2160]),
            Rect([3531, 2088, 3840, 2160]),
        ];
        let gaps = available_spaces(bar, &blocked, 144);
        assert_eq!(
            choose_space(&gaps, 144, Some(450)),
            Some(Rect([450, 2088, 990, 2160]))
        );
        assert_eq!(
            choose_space(&gaps, 144, Some(2650)),
            Some(Rect([2650, 2088, 3190, 2160]))
        );
        for x in (-1000..5000).step_by(7) {
            let target = choose_space(&gaps, 144, Some(x)).unwrap();
            assert!(target.0[0] >= bar.0[0] && target.0[2] <= bar.0[2]);
            assert!(
                blocked
                    .iter()
                    .all(|r| target.0[2] <= r.0[0] || target.0[0] >= r.0[2])
            );
        }
        // A saved relative position still lands in a legal gap after a DPI/layout change.
        let fraction = 2650.0 / 3840.0;
        let resized = available_spaces(Rect([-1920, 0, 0, 48]), &[Rect([-1200, 0, -600, 48])], 96);
        let preferred = -1920 + (fraction * 1920.0) as i32;
        assert_eq!(
            choose_space(&resized, 96, Some(preferred)),
            Some(Rect([-594, 0, -234, 48]))
        );
    }
}

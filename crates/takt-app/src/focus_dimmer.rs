//! Zero-overhead OLED Focus Dimmer: places a single click-through layered black scrim
//! directly underneath the active floating window to reduce eye strain & OLED burn-in.
//! Automatically hides on maximized/fullscreen apps, games, topmost popups, and shell overlays.

use std::sync::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, GetMonitorInfoW, GetStockObject, InvalidateRect,
    MonitorFromWindow, UpdateWindow, BLACK_BRUSH, HBRUSH, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClassNameW, GetForegroundWindow,
    GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsZoomed, RegisterClassW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, GWL_EXSTYLE, LWA_ALPHA, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const DIMMER_CLASS: PCWSTR = w!("TaktFocusDimmerClass");

#[derive(Default)]
struct DimmerState {
    hwnd: isize,
    visible: bool,
    alpha: u8,
    last_fg: isize,
    last_rect: (i32, i32, i32, i32),
}

static STATE: Mutex<DimmerState> = Mutex::new(DimmerState {
    hwnd: 0,
    visible: false,
    alpha: 0,
    last_fg: 0,
    last_rect: (0, 0, 0, 0),
});

fn opacity_to_alpha(opacity: f32) -> u8 {
    (opacity.clamp(0.05, 0.65) * 255.0).round() as u8
}

fn should_skip_class(cls: &str) -> bool {
    matches!(
        cls,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "#32768"
            | "TaskListThumbnailWnd"
            | "TaktFocusDimmerClass"
            | "TaktSwipeStageClass"
            | "TaktToteClass"
            | "TaktLookupCardClass"
            | "TaktTrayMenuClass"
            | "TaktToastClass"
    )
}

fn should_skip_exe(exe: &str) -> bool {
    let low = exe.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "takt.exe"
            | "luch.exe"
            | "kadr.exe"
            | "quicknoteglass.exe"
            | "smooth.exe"
            | "searchhost.exe"
            | "startmenuexperiencehost.exe"
            | "shellexperiencehost.exe"
            | "lockapp.exe"
    )
}

fn read_class_and_exe(hwnd: HWND) -> (String, String) {
    let mut cbuf = [0u16; 128];
    let clen = unsafe { GetClassNameW(hwnd, &mut cbuf) } as usize;
    let cls = String::from_utf16_lossy(&cbuf[..clen]);

    let mut pid: u32 = 0;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    let mut exe = String::new();
    if pid != 0 {
        unsafe {
            if let Ok(hp) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut pbuf = [0u16; 512];
                let mut plen = pbuf.len() as u32;
                if QueryFullProcessImageNameW(
                    hp,
                    PROCESS_NAME_FORMAT(0),
                    windows::core::PWSTR(pbuf.as_mut_ptr()),
                    &mut plen,
                )
                .is_ok()
                    && plen > 0
                {
                    let full = String::from_utf16_lossy(&pbuf[..plen as usize]);
                    exe = full.rsplit('\\').next().unwrap_or(&full).to_string();
                }
                let _ = windows::Win32::Foundation::CloseHandle(hp);
            }
        }
    }
    (cls, exe)
}

unsafe extern "system" fn dimmer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                let _ = FillRect(hdc, &ps.rcPaint, brush);
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_hwnd(st: &mut DimmerState) -> Option<HWND> {
    if st.hwnd != 0 {
        return Some(HWND(st.hwnd as *mut _));
    }
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(dimmer_wnd_proc),
            hInstance: hinst.into(),
            hbrBackground: HBRUSH(
                windows::Win32::Graphics::Gdi::GetStockObject(
                    windows::Win32::Graphics::Gdi::BLACK_BRUSH,
                )
                .0,
            ),
            lpszClassName: DIMMER_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            DIMMER_CLASS,
            w!("Takt Focus Dimmer"),
            WS_POPUP,
            0,
            0,
            100,
            100,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd.0 as isize;
        st.visible = false;
        st.alpha = 0;
        Some(hwnd)
    }
}

fn hide_inner(st: &mut DimmerState) {
    if st.hwnd != 0 && st.visible {
        unsafe {
            let _ = ShowWindow(HWND(st.hwnd as *mut _), SW_HIDE);
        }
        st.visible = false;
        st.last_fg = 0;
    }
}

pub fn hide() {
    if let Ok(mut st) = STATE.lock() {
        hide_inner(&mut st);
    }
}

pub fn destroy() {
    if let Ok(mut st) = STATE.lock() {
        if st.hwnd != 0 {
            let h = HWND(st.hwnd as *mut _);
            st.hwnd = 0;
            st.visible = false;
            st.last_fg = 0;
            st.alpha = 0;
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

fn covers_work_area(win_r: &RECT, work_r: &RECT) -> bool {
    let ww = (work_r.right - work_r.left).max(1) as i64;
    let wh = (work_r.bottom - work_r.top).max(1) as i64;
    let ix0 = win_r.left.max(work_r.left);
    let iy0 = win_r.top.max(work_r.top);
    let ix1 = win_r.right.min(work_r.right);
    let iy1 = win_r.bottom.min(work_r.bottom);
    if ix1 <= ix0 || iy1 <= iy0 {
        return false;
    }
    let inter_area = (ix1 - ix0) as i64 * (iy1 - iy0) as i64;
    let work_area = ww * wh;
    inter_area * 100 >= work_area * 96
}

pub fn sync(enabled: bool, opacity: f32, suppressed: bool) {
    let Ok(mut st) = STATE.lock() else { return };
    if !enabled || suppressed {
        hide_inner(&mut st);
        return;
    }

    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || IsIconic(fg).as_bool() || IsZoomed(fg).as_bool() {
            hide_inner(&mut st);
            return;
        }
        // Never promote dimmer into topmost band
        let ex = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOPMOST.0) != 0 {
            hide_inner(&mut st);
            return;
        }
        let (cls, exe) = read_class_and_exe(fg);
        if should_skip_class(&cls) || should_skip_exe(&exe) {
            hide_inner(&mut st);
            return;
        }

        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            hide_inner(&mut st);
            return;
        }

        let mut ext = RECT::default();
        let got_ext = DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut ext as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if !got_ext && GetWindowRect(fg, &mut ext).is_err() {
            hide_inner(&mut st);
            return;
        }
        if covers_work_area(&ext, &mi.rcWork) {
            hide_inner(&mut st);
            return;
        }

        let Some(dim_hwnd) = ensure_hwnd(&mut st) else {
            return;
        };
        let target_alpha = opacity_to_alpha(opacity);
        let wr = mi.rcWork;
        let rect_tuple = (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
        let fg_raw = fg.0 as isize;

        if st.alpha != target_alpha {
            let _ = SetLayeredWindowAttributes(dim_hwnd, COLORREF(0), target_alpha, LWA_ALPHA);
            st.alpha = target_alpha;
        }
        if !st.visible || st.last_fg != fg_raw || st.last_rect != rect_tuple {
            let was_hidden = !st.visible;
            let _ = SetWindowPos(
                dim_hwnd,
                fg,
                rect_tuple.0,
                rect_tuple.1,
                rect_tuple.2,
                rect_tuple.3,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if was_hidden {
                let _ = InvalidateRect(dim_hwnd, None, false);
                let _ = UpdateWindow(dim_hwnd);
            }
            st.visible = true;
            st.last_fg = fg_raw;
            st.last_rect = rect_tuple;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    static DIM_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn focus_dimmer_lifecycle_and_alpha_clamp() {
        let _g = DIM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(opacity_to_alpha(0.0), 13);
        assert_eq!(opacity_to_alpha(0.99), 166);
        assert_eq!(opacity_to_alpha(0.34), 87);

        let full = RECT { left: 0, top: 0, right: 1920, bottom: 1030 };
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        assert!(covers_work_area(&full, &work));
        let floating = RECT { left: 200, top: 120, right: 1200, bottom: 800 };
        assert!(!covers_work_area(&floating, &work));

        let hwnd = {
            let mut st = STATE.lock().unwrap();
            let h = ensure_hwnd(&mut st).expect("dimmer hwnd");
            unsafe {
                assert!(IsWindow(h).as_bool());
            }
            h
        };
        hide();
        destroy();
        unsafe {
            assert!(!IsWindow(hwnd).as_bool());
        }
    }
}

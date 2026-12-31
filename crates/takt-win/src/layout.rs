use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardLayoutList, GetKeyState, SendInput, HKL, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_CAPITAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, PostMessageW, SendMessageTimeoutW, GUITHREADINFO,
    GWL_STYLE, SMTO_ABORTIFHUNG, WM_INPUTLANGCHANGEREQUEST,
};

static FG_CACHE: Mutex<Option<(Instant, ForegroundCtx)>> = Mutex::new(None);
const FG_CACHE_TTL: Duration = Duration::from_millis(200);

const ES_PASSWORD: i32 = 0x0020;
const EM_GETPASSWORDCHAR: u32 = 0x00D2;
const HKL_RU: isize = 0x0419_0419;
const HKL_EN: isize = 0x0409_0409;

#[derive(Clone, Debug, Default)]
pub struct ForegroundCtx {
    pub hwnd: isize,
    pub pid: u32,
    pub tid: u32,
    pub exe_name: String,
    pub class_name: String,
    pub is_fullscreen: bool,
    pub is_password_field: bool,
}

pub fn hwnd_from_isize(h: isize) -> HWND {
    HWND(h as *mut _)
}

pub fn is_active_layout_ru(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let tid = GetWindowThreadProcessId(hwnd, None);
        let hkl = GetKeyboardLayout(tid);
        ((hkl.0 as usize) & 0xFFFF) == 0x0419
    }
}

fn find_installed_hkl(lang_id: u16) -> isize {
    let mut list = [HKL(std::ptr::null_mut()); 16];
    let n = unsafe { GetKeyboardLayoutList(Some(&mut list)) };
    if n > 0 {
        for &hkl in &list[..(n as usize).min(list.len())] {
            if ((hkl.0 as usize) & 0xFFFF) == lang_id as usize {
                return hkl.0 as isize;
            }
        }
    }
    if lang_id == 0x0419 { HKL_RU } else { HKL_EN }
}

pub fn switch_window_layout(hwnd: HWND, to_ru: bool) {
    if hwnd.0.is_null() {
        return;
    }
    let hkl = find_installed_hkl(if to_ru { 0x0419 } else { 0x0409 });
    unsafe {
        let tid = GetWindowThreadProcessId(hwnd, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let _ = PostMessageW(hwnd, WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(hkl));
        if tid != 0 && GetGUIThreadInfo(tid, &mut info).is_ok() {
            let focus = info.hwndFocus;
            if !focus.0.is_null() && focus != hwnd {
                let _ = PostMessageW(focus, WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(hkl));
            }
        }
    }
}

fn read_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len])
}

fn read_exe_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(hproc);
        if !ok || size == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        full.rsplit('\\').next().unwrap_or(&full).to_string()
    }
}

fn is_window_fullscreen(hwnd: HWND, class_name: &str) -> bool {
    if matches!(class_name, "Progman" | "WorkerW" | "Shell_TrayWnd") {
        return false;
    }
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        if (style & 0x00C0_0000) != 0 {
            // WS_CAPTION present -> normal window, not exclusive/borderless fullscreen
            return false;
        }
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return false;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let mw = mi.rcMonitor.right - mi.rcMonitor.left;
        let mh = mi.rcMonitor.bottom - mi.rcMonitor.top;
        (wr.right - wr.left) >= mw && (wr.bottom - wr.top) >= mh
    }
}

pub fn is_focused_password_control(tid: u32) -> bool {
    if tid == 0 {
        return false;
    }
    unsafe {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut info).is_err() {
            return false;
        }
        let focus = info.hwndFocus;
        if focus.0.is_null() {
            return false;
        }
        let style = GetWindowLongW(focus, GWL_STYLE);
        if (style & ES_PASSWORD) != 0 {
            return true;
        }
        let mut res: usize = 0;
        let ok = SendMessageTimeoutW(
            focus,
            EM_GETPASSWORDCHAR,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            25,
            Some(&mut res),
        );
        ok.0 != 0 && res != 0
    }
}

pub fn foreground_context_fast() -> ForegroundCtx {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return ForegroundCtx::default();
        }
        let hwnd_raw = hwnd.0 as isize;
        let now = Instant::now();
        if let Ok(g) = FG_CACHE.try_lock() {
            if let Some((ts, ref cached)) = *g {
                if cached.hwnd == hwnd_raw && now.duration_since(ts) < FG_CACHE_TTL {
                    return cached.clone();
                }
            }
        }
        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let class_name = read_class_name(hwnd);
        let exe_name = read_exe_name(pid);
        let is_fullscreen = is_window_fullscreen(hwnd, &class_name);
        let ctx = ForegroundCtx {
            hwnd: hwnd_raw,
            pid,
            tid,
            exe_name,
            class_name,
            is_fullscreen,
            is_password_field: false,
        };
        if let Ok(mut g) = FG_CACHE.try_lock() {
            *g = Some((now, ctx.clone()));
        }
        ctx
    }
}

pub fn is_telegram_media_viewer_foreground() -> bool {
    let ctx = foreground_context_fast();
    if ctx.hwnd == 0 || !ctx.exe_name.eq_ignore_ascii_case("Telegram.exe") {
        return false;
    }
    let mut tbuf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd_from_isize(ctx.hwnd), &mut tbuf) };
    let title_low = if len > 0 {
        String::from_utf16_lossy(&tbuf[..len as usize])
            .trim()
            .to_lowercase()
    } else {
        String::new()
    };
    if title_low.contains("media") || title_low.contains("медиа") {
        return true;
    }
    ctx.is_fullscreen && !title_low.starts_with("telegram")
}

pub fn turn_off_capslock_if_on() {
    unsafe {
        if (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 {
            let inputs = [
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_CAPITAL,
                            wScan: 0x3A,
                            dwFlags: KEYBD_EVENT_FLAGS(0),
                            time: 0,
                            dwExtraInfo: crate::inject::TAKT_EXTRA_INFO,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_CAPITAL,
                            wScan: 0x3A,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: crate::inject::TAKT_EXTRA_INFO,
                        },
                    },
                },
            ];
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

pub fn foreground_context() -> ForegroundCtx {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return ForegroundCtx::default();
        }
        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let class_name = read_class_name(hwnd);
        let exe_name = read_exe_name(pid);
        let is_fullscreen = is_window_fullscreen(hwnd, &class_name);
        let is_password_field = is_focused_password_control(tid);
        ForegroundCtx {
            hwnd: hwnd.0 as isize,
            pid,
            tid,
            exe_name,
            class_name,
            is_fullscreen,
            is_password_field,
        }
    }
}

pub fn is_browser_exe(exe: &str) -> bool {
    matches!(
        exe.to_ascii_lowercase().as_str(),
        "chrome.exe" | "msedge.exe" | "firefox.exe" | "browser.exe" | "brave.exe" | "vivaldi.exe" | "opera.exe"
    )
}

pub fn is_file_manager(ctx: &ForegroundCtx) -> bool {
    ctx.exe_name.eq_ignore_ascii_case("arke.exe")
        || matches!(
            ctx.class_name.as_str(),
            "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW" | "#32770"
        )
}

pub fn is_dialog_32770(ctx: &ForegroundCtx) -> bool {
    ctx.class_name == "#32770"
}

pub fn is_launcher_exe(exe: &str) -> bool {
    exe.eq_ignore_ascii_case("luch.exe")
}

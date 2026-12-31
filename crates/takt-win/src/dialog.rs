use crate::inject::{
    clipboard_clear, clipboard_get_text, clipboard_set_text, send_ctrl_shift_vk_sc, send_ctrl_vk_sc,
};
use crate::layout::ForegroundCtx;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use takt_core::{
    expand_env_vars, normalize_copied_paths, parse_arke_last_folder_from_json, parse_dialog_target,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, PostMessageW, SendMessageW, SW_SHOWNORMAL, WM_GETTEXT,
    WM_KEYDOWN, WM_KEYUP, WM_SETTEXT,
};

const VK_RETURN_U: usize = 0x0D;

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn launch_shell_target(target_raw: &str) {
    let expanded = expand_env_vars(target_raw);
    let path = if Path::new(&expanded).exists() {
        expanded
    } else {
        "explorer.exe".to_string()
    };
    let wp = wide_null(&path);
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(wp.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

fn read_arke_last_folder() -> Option<String> {
    let appdata = std::env::var("APPDATA").ok()?;
    let settings = Path::new(&appdata).join("Arke").join("settings.json");
    let raw = fs::read_to_string(settings).ok()?;
    let dir = parse_arke_last_folder_from_json(&raw)?;
    if Path::new(&dir).is_dir() {
        Some(dir)
    } else {
        None
    }
}

unsafe extern "system" fn find_edit_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf) as usize;
    let cls = String::from_utf16_lossy(&buf[..len]);
    if cls.eq_ignore_ascii_case("Edit") {
        *(lparam.0 as *mut HWND) = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

fn find_dialog_edit(dialog: HWND) -> Option<HWND> {
    let mut found = HWND(std::ptr::null_mut());
    unsafe {
        let _ = EnumChildWindows(dialog, Some(find_edit_proc), LPARAM(&mut found as *mut _ as isize));
    }
    if found.0.is_null() {
        None
    } else {
        Some(found)
    }
}

fn get_edit_text(edit: HWND) -> String {
    let mut buf = [0u16; 1024];
    let len = unsafe {
        SendMessageW(
            edit,
            WM_GETTEXT,
            WPARAM(buf.len()),
            LPARAM(buf.as_mut_ptr() as isize),
        )
        .0 as usize
    };
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

fn set_edit_text(edit: HWND, text: &str) {
    let w = wide_null(text);
    unsafe {
        let _ = SendMessageW(edit, WM_SETTEXT, WPARAM(0), LPARAM(w.as_ptr() as isize));
    }
}

pub fn jump_dialog_to_path(dialog: HWND) -> Option<String> {
    let raw_clip = clipboard_get_text().unwrap_or_default();
    let arke_dir = read_arke_last_folder();
    let target = parse_dialog_target(
        &raw_clip,
        arke_dir.as_deref(),
        |p| p.exists(),
        |p| p.is_dir(),
    )?;
    let edit = find_dialog_edit(dialog)?;
    let orig_name = get_edit_text(edit).trim().to_string();

    unsafe {
        let _ = SetFocus(edit);
    }
    set_edit_text(edit, &target.dir);
    thread::sleep(Duration::from_millis(35));
    unsafe {
        let _ = PostMessageW(edit, WM_KEYDOWN, WPARAM(VK_RETURN_U), LPARAM(0));
        let _ = PostMessageW(edit, WM_KEYUP, WPARAM(VK_RETURN_U), LPARAM(0));
    }

    let deadline = Instant::now() + Duration::from_millis(700);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(35));
        let cur = get_edit_text(edit);
        if cur.is_empty() || cur != target.dir {
            break;
        }
    }
    thread::sleep(Duration::from_millis(45));

    let final_name = if !target.names.is_empty() {
        target.names.as_str()
    } else {
        orig_name.as_str()
    };
    if !final_name.is_empty() {
        set_edit_text(edit, final_name);
    }

    if !target.names.is_empty() {
        Some(format!("{} → {}", target.source, target.names))
    } else {
        Some(format!("{} → {}", target.source, target.dir))
    }
}

pub fn copy_selected_paths(ctx: &ForegroundCtx, as_wsl: bool) -> Option<String> {
    let saved = clipboard_get_text();
    clipboard_clear();

    let is_arke = ctx.exe_name.eq_ignore_ascii_case("arke.exe");
    if is_arke {
        send_ctrl_shift_vk_sc(b'C' as u16, 0x2E);
    } else {
        send_ctrl_vk_sc(b'C' as u16, 0x2E);
    }

    let mut copied = None;
    for _ in 0..18 {
        thread::sleep(Duration::from_millis(20));
        if let Some(t) = clipboard_get_text() {
            if !t.is_empty() {
                copied = Some(t);
                break;
            }
        }
    }
    if copied.is_none() && is_arke {
        send_ctrl_vk_sc(b'C' as u16, 0x2E);
        for _ in 0..16 {
            thread::sleep(Duration::from_millis(20));
            if let Some(t) = clipboard_get_text() {
                if !t.is_empty() {
                    copied = Some(t);
                    break;
                }
            }
        }
    }

    let Some(raw) = copied else {
        if let Some(s) = saved {
            clipboard_set_text(&s);
        }
        return None;
    };

    let norm = normalize_copied_paths(&raw, as_wsl);
    if norm.is_empty() {
        if let Some(s) = saved {
            clipboard_set_text(&s);
        }
        return None;
    }
    clipboard_set_text(&norm);
    let prefix = if as_wsl { "WSL" } else { "Путь" };
    Some(format!("{prefix}: {norm}"))
}

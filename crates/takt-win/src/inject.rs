use crate::layout::switch_window_layout;
use std::thread;
use std::time::Duration;
use takt_lang::convert_string;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_BACK,
    VK_CONTROL,
    VK_F4, VK_HOME, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RETURN, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_SHIFT, VK_SPACE, VK_TAB,
};

pub const TAKT_EXTRA_INFO: usize = 0x5441_4B54; // "TAKT"
const CF_UNICODETEXT: u32 = 13;

fn kb_input(vk: u16, sc: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: sc,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: TAKT_EXTRA_INFO,
            },
        },
    }
}

fn mouse_input(flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: TAKT_EXTRA_INFO,
            },
        },
    }
}

fn ext_flag(vk: u16) -> KEYBD_EVENT_FLAGS {
    if matches!(vk, 0x21..=0x28 | 0x2D | 0x2E) {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    }
}

fn send_inputs(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    unsafe {
        let _ = SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn send_ctrl_wheel(steps: i32) {
    if steps == 0 {
        return;
    }
    let count = steps.abs().min(4) as usize;
    let wheel_delta = (steps.signum() * 120) as u32;
    let mut inputs = Vec::with_capacity(count + 2);
    inputs.push(kb_input(VK_LCONTROL.0, 0x1D, KEYBD_EVENT_FLAGS(0)));
    for _ in 0..count {
        inputs.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: wheel_delta,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: TAKT_EXTRA_INFO,
                },
            },
        });
    }
    inputs.push(kb_input(VK_LCONTROL.0, 0x1D, KEYEVENTF_KEYUP));
    send_inputs(&inputs);
}

pub fn send_alt_mask() {
    send_inputs(&[
        kb_input(0xE8, 0, KEYBD_EVENT_FLAGS(0)),
        kb_input(0xE8, 0, KEYEVENTF_KEYUP),
    ]);
}

pub fn send_ctrl_vk_sc(vk: u16, sc: u16) {
    let inputs = [
        kb_input(0xE8, 0, KEYBD_EVENT_FLAGS(0)),
        kb_input(0xE8, 0, KEYEVENTF_KEYUP),
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
        kb_input(VK_RMENU.0, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYBD_EVENT_FLAGS(0)),
        kb_input(vk, sc, KEYBD_EVENT_FLAGS(0)),
        kb_input(vk, sc, KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYEVENTF_KEYUP),
    ];
    send_inputs(&inputs);
}

pub fn send_ctrl_vk(vk: u16) {
    let ef = ext_flag(vk);
    send_inputs(&[
        kb_input(0xE8, 0, KEYBD_EVENT_FLAGS(0)),
        kb_input(0xE8, 0, KEYEVENTF_KEYUP),
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
        kb_input(VK_RMENU.0, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYBD_EVENT_FLAGS(0)),
        kb_input(vk, 0, ef),
        kb_input(vk, 0, ef | KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYEVENTF_KEYUP),
    ]);
}

pub fn send_ctrl_shift_vk_sc(vk: u16, sc: u16) {
    send_inputs(&[
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
        kb_input(VK_RMENU.0, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYBD_EVENT_FLAGS(0)),
        kb_input(VK_LSHIFT.0, 0x2A, KEYBD_EVENT_FLAGS(0)),
        kb_input(vk, sc, KEYBD_EVENT_FLAGS(0)),
        kb_input(vk, sc, KEYEVENTF_KEYUP),
        kb_input(VK_LSHIFT.0, 0x2A, KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYEVENTF_KEYUP),
    ]);
}

pub fn send_vk(vk: u16) {
    let ef = ext_flag(vk);
    send_inputs(&[
        kb_input(0xE8, 0, KEYBD_EVENT_FLAGS(0)),
        kb_input(0xE8, 0, KEYEVENTF_KEYUP),
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
        kb_input(VK_RMENU.0, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        kb_input(vk, 0, ef),
        kb_input(vk, 0, ef | KEYEVENTF_KEYUP),
    ]);
}

pub fn send_alt_f4() {
    send_inputs(&[
        kb_input(VK_LMENU.0, 0x38, KEYBD_EVENT_FLAGS(0)),
        kb_input(VK_F4.0, 0x3E, KEYBD_EVENT_FLAGS(0)),
        kb_input(VK_F4.0, 0x3E, KEYEVENTF_KEYUP),
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
    ]);
}

pub fn send_win_shift_s() {
    send_inputs(&[
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
        kb_input(VK_RMENU.0, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        kb_input(VK_LWIN.0, 0x5B, KEYBD_EVENT_FLAGS(0)),
        kb_input(VK_LSHIFT.0, 0x2A, KEYBD_EVENT_FLAGS(0)),
        kb_input(b'S' as u16, 0x1F, KEYBD_EVENT_FLAGS(0)),
        kb_input(b'S' as u16, 0x1F, KEYEVENTF_KEYUP),
        kb_input(VK_LSHIFT.0, 0x2A, KEYEVENTF_KEYUP),
        kb_input(VK_LWIN.0, 0x5B, KEYEVENTF_KEYUP),
    ]);
}

pub fn send_ctrl_click() {
    send_inputs(&[
        kb_input(VK_LMENU.0, 0x38, KEYEVENTF_KEYUP),
        kb_input(VK_RMENU.0, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYBD_EVENT_FLAGS(0)),
        mouse_input(MOUSEEVENTF_LEFTDOWN),
        mouse_input(MOUSEEVENTF_LEFTUP),
        kb_input(VK_LCONTROL.0, 0x1D, KEYEVENTF_KEYUP),
    ]);
}

pub fn send_sc_key(sc: u16) {
    send_inputs(&[
        kb_input(0, sc, KEYEVENTF_SCANCODE),
        kb_input(0, sc, KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP),
    ]);
}

pub fn send_unicode_text(text: &str) {
    if text.is_empty() {
        return;
    }
    let mut inputs = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        inputs.push(kb_input(0, unit, KEYEVENTF_UNICODE));
        inputs.push(kb_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    send_inputs(&inputs);
}

/// Replaces text in place with zero clipboard usage.
pub fn replace_in_place(backspaces: usize, replacement: &str, trailing_char: Option<char>) {
    let mut inputs = Vec::with_capacity(backspaces * 2 + replacement.len() * 2 + 8);
    inputs.push(kb_input(VK_LSHIFT.0, 0, KEYEVENTF_KEYUP));
    inputs.push(kb_input(VK_RSHIFT.0, 0, KEYEVENTF_KEYUP));
    inputs.push(kb_input(VK_SHIFT.0, 0, KEYEVENTF_KEYUP));
    inputs.push(kb_input(VK_CONTROL.0, 0, KEYEVENTF_KEYUP));
    for _ in 0..backspaces {
        inputs.push(kb_input(VK_BACK.0, 0, KEYBD_EVENT_FLAGS(0)));
        inputs.push(kb_input(VK_BACK.0, 0, KEYEVENTF_KEYUP));
    }
    for unit in replacement.encode_utf16() {
        inputs.push(kb_input(0, unit, KEYEVENTF_UNICODE));
        inputs.push(kb_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    match trailing_char {
        Some(' ') => {
            inputs.push(kb_input(VK_SPACE.0, 0, KEYBD_EVENT_FLAGS(0)));
            inputs.push(kb_input(VK_SPACE.0, 0, KEYEVENTF_KEYUP));
        }
        Some('\r') => {
            inputs.push(kb_input(VK_RETURN.0, 0, KEYBD_EVENT_FLAGS(0)));
            inputs.push(kb_input(VK_RETURN.0, 0, KEYEVENTF_KEYUP));
        }
        Some('\t') => {
            inputs.push(kb_input(VK_TAB.0, 0, KEYBD_EVENT_FLAGS(0)));
            inputs.push(kb_input(VK_TAB.0, 0, KEYEVENTF_KEYUP));
        }
        Some(tc) => {
            let mut buf = [0u16; 2];
            for &unit in tc.encode_utf16(&mut buf).iter() {
                inputs.push(kb_input(0, unit, KEYEVENTF_UNICODE));
                inputs.push(kb_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
        }
        None => {}
    }
    send_inputs(&inputs);
}

pub fn clipboard_get_text() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND(std::ptr::null_mut())).is_err() {
            return None;
        }
        let res = (|| -> Option<String> {
            let h: HANDLE = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hg = HGLOBAL(h.0);
            let ptr = GlobalLock(hg) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < 65536 && *ptr.add(len) != 0 {
                len += 1;
            }
            let txt = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hg);
            Some(txt)
        })();
        let _ = CloseClipboard();
        res
    }
}

pub fn clipboard_set_text(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(HWND(std::ptr::null_mut())).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = if let Ok(hg) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            let ptr = GlobalLock(hg) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hg);
                SetClipboardData(CF_UNICODETEXT, HANDLE(hg.0)).is_ok()
            } else {
                false
            }
        } else {
            false
        };
        let _ = CloseClipboard();
        ok
    }
}

pub fn clipboard_clear() {
    unsafe {
        if OpenClipboard(HWND(std::ptr::null_mut())).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

fn wait_clipboard_text(timeout_ms: u64) -> Option<String> {
    let steps = (timeout_ms / 20).max(1);
    for _ in 0..steps {
        thread::sleep(Duration::from_millis(20));
        if let Some(t) = clipboard_get_text() {
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

/// Converts selected text or the line before the cursor (for Copilot/Shift+Pause & launchers).
pub fn convert_line_via_clipboard(hwnd: HWND, convert_all: bool, is_launcher: bool) -> Option<String> {
    let saved = clipboard_get_text();
    let active_ru = crate::layout::is_active_layout_ru(hwnd);
    clipboard_clear();

    if is_launcher {
        send_ctrl_vk_sc(b'A' as u16, 0x1E);
        thread::sleep(Duration::from_millis(20));
        send_ctrl_vk_sc(b'C' as u16, 0x2E);
        let Some(query) = wait_clipboard_text(240) else {
            if let Some(s) = saved {
                clipboard_set_text(&s);
            }
            return None;
        };
        let (new_text, target_ru) = if convert_all {
            let c = convert_string(&query, active_ru);
            (c.text, c.target_is_ru)
        } else if let Some((prefix, word, trailing)) = split_last_word(&query) {
            let c = convert_string(word, active_ru);
            (format!("{prefix}{}{trailing}", c.text), c.target_is_ru)
        } else {
            if let Some(s) = saved {
                clipboard_set_text(&s);
            }
            return None;
        };
        send_ctrl_vk_sc(b'A' as u16, 0x1E);
        send_unicode_text(&new_text);
        switch_window_layout(hwnd, target_ru);
        if let Some(s) = saved {
            clipboard_set_text(&s);
        }
        return Some(new_text);
    }

    // Standard apps: check manual selection first (ALWAYS convert entire explicit selection)
    send_ctrl_vk_sc(b'C' as u16, 0x2E);
    let explicit_sel = wait_clipboard_text(140);
    let convert_whole = convert_all || explicit_sel.is_some();
    let text_opt = explicit_sel.or_else(|| {
        send_inputs(&[
            kb_input(VK_LSHIFT.0, 0, KEYBD_EVENT_FLAGS(0)),
            kb_input(VK_HOME.0, 0, KEYEVENTF_EXTENDEDKEY),
            kb_input(VK_HOME.0, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
            kb_input(VK_LSHIFT.0, 0, KEYEVENTF_KEYUP),
        ]);
        thread::sleep(Duration::from_millis(25));
        send_ctrl_vk_sc(b'C' as u16, 0x2E);
        wait_clipboard_text(220)
    });

    let Some(text) = text_opt else {
        send_vk(VK_RIGHT.0);
        if let Some(s) = saved {
            clipboard_set_text(&s);
        }
        return None;
    };

    let (new_text, target_ru) = if convert_whole {
        let c = convert_string(&text, active_ru);
        (c.text, c.target_is_ru)
    } else if let Some((prefix, word, trailing)) = split_last_word(&text) {
        let c = convert_string(word, active_ru);
        (format!("{prefix}{}{trailing}", c.text), c.target_is_ru)
    } else {
        send_vk(VK_RIGHT.0);
        if let Some(s) = saved {
            clipboard_set_text(&s);
        }
        return None;
    };

    send_unicode_text(&new_text);
    switch_window_layout(hwnd, target_ru);
    if let Some(s) = saved {
        clipboard_set_text(&s);
    }
    Some(new_text)
}

pub fn split_last_word(s: &str) -> Option<(&str, &str, &str)> {
    let end_non_ws = s.rfind(|c: char| !c.is_whitespace())?;
    let end_byte = end_non_ws + s[end_non_ws..].chars().next()?.len_utf8();
    let before_trailing = &s[..end_byte];
    let word_start = before_trailing
        .rfind(char::is_whitespace)
        .map(|i| i + before_trailing[i..].chars().next().unwrap().len_utf8())
        .unwrap_or(0);
    Some((&s[..word_start], &s[word_start..end_byte], &s[end_byte..]))
}

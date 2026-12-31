use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use takt_core::{ExceptionStore, TaktConfig};
use takt_lang::{classify_word, match_hotstring, AutoDecision, TypedWordBuffer};
use takt_win::{
    foreground_context_fast, is_browser_exe, is_dialog_32770, is_file_manager,
    is_focused_password_control, TAKT_EXTRA_INFO,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, ToUnicodeEx, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_END, VK_ESCAPE, VK_F12, VK_F23, VK_F4, VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_NEXT, VK_PAUSE, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, MSLLHOOKSTRUCT, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WH_KEYBOARD_LL, WH_MOUSE_LL,
};

pub const WM_TAKT_ACTION: u32 = WM_APP + 31;

#[derive(Clone, Debug)]
pub enum TaktAction {
    CtrlVkSc(u16, u16),
    SendVk(u16),
    CtrlVk(u16),
    AltQ,
    WinShiftS,
    StressMark,
    BrowserCtrlClick,
    AltClickPath {
        x: i32,
        y: i32,
        browser_fallback: bool,
    },
    LaunchArke,
    LaunchExplorer,
    CopyPaths { as_wsl: bool },
    SmartDialogJump,
    QuickNoteToggle,
    ToggleFocusDimmer,
    TriggerLookUp,
    DismissLookUp,
    ToggleTote,
    DismissTote,
    CancelSwipeStage,
    GuardMyAsus,
    ManualConvertLastWord,
    ManualConvertLine,
    AutoSwitch {
        hwnd: isize,
        raw: String,
        converted: String,
        target_is_ru: bool,
        trailing: char,
    },
    FixCapsLock {
        hwnd: isize,
        raw: String,
        fixed: String,
        trailing: char,
    },
    Hotstring {
        backspaces: usize,
        replacement: String,
        trailing: char,
    },
}

pub struct HookShared {
    pub host_hwnd: isize,
    pub cfg: RwLock<Arc<TaktConfig>>,
    pub exceptions: Mutex<ExceptionStore>,
    pub buffer: Mutex<TypedWordBuffer>,
    pub queue: Mutex<VecDeque<TaktAction>>,
}

impl HookShared {
    pub fn cfg_snapshot(&self) -> Arc<TaktConfig> {
        self.cfg
            .read()
            .ok()
            .map(|g| Arc::clone(&*g))
            .unwrap_or_else(|| Arc::new(TaktConfig::default()))
    }
}

static SHARED: OnceLock<Arc<HookShared>> = OnceLock::new();
static mut KB_HOOK: HHOOK = HHOOK(std::ptr::null_mut());
static mut MS_HOOK: HHOOK = HHOOK(std::ptr::null_mut());
static mut LSHIFT_HELD: bool = false;
static mut LSHIFT_CLEAN: bool = false;
static mut LAST_LSHIFT_UP_MS: u32 = 0;
static mut LALT_HELD: bool = false;
static mut RALT_HELD: bool = false;
const SUPPRESSED_SC_LEN: usize = 128;
static mut SUPPRESSED_SC: [bool; SUPPRESSED_SC_LEN] = [false; SUPPRESSED_SC_LEN];

unsafe fn suppress_sc(sc: u32) {
    if (sc as usize) < SUPPRESSED_SC_LEN {
        SUPPRESSED_SC[sc as usize] = true;
    }
}

fn key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) & -32768) != 0 }
}

fn push_action(shared: &HookShared, act: TaktAction) {
    if let Ok(mut q) = shared.queue.lock() {
        q.push_back(act);
    }
    unsafe {
        let _ = PostMessageW(
            HWND(shared.host_hwnd as *mut _),
            WM_TAKT_ACTION,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn mac_ctrl_scancode_vk(sc: u32) -> Option<(u16, u16)> {
    match sc {
        0x2E => Some((b'C' as u16, 0x2E)),
        0x2F => Some((b'V' as u16, 0x2F)),
        0x2D => Some((b'X' as u16, 0x2D)),
        0x2C => Some((b'Z' as u16, 0x2C)),
        0x15 => Some((b'Y' as u16, 0x15)),
        0x1E => Some((b'A' as u16, 0x1E)),
        0x1F => Some((b'S' as u16, 0x1F)),
        0x21 => Some((b'F' as u16, 0x21)),
        0x14 => Some((b'T' as u16, 0x14)),
        0x11 => Some((b'W' as u16, 0x11)),
        0x13 => Some((b'R' as u16, 0x13)),
        0x31 => Some((b'N' as u16, 0x31)),
        0x19 => Some((b'P' as u16, 0x19)),
        _ => None,
    }
}

fn translate_printable_char(vk: u32, sc: u32, shift: bool, tid: u32) -> Option<char> {
    let mut state = [0u8; 256];
    if shift {
        state[VK_SHIFT.0 as usize] = 0x80;
    }
    let mut out = [0u16; 8];
    let rc = unsafe {
        let hkl = GetKeyboardLayout(tid);
        ToUnicodeEx(vk, sc, &state, &mut out, 0x4, hkl)
    };
    if rc == 1 {
        char::from_u32(out[0] as u32).filter(|c| !c.is_control())
    } else {
        None
    }
}

fn is_word_delimiter(vk: u32, ch: Option<char>) -> Option<char> {
    if vk == VK_SPACE.0 as u32 {
        return Some(' ');
    }
    if vk == VK_RETURN.0 as u32 {
        return Some('\r');
    }
    if vk == VK_TAB.0 as u32 {
        return Some('\t');
    }
    match ch {
        Some(' ' | '!' | '?' | ')') => ch,
        _ => None,
    }
}

unsafe extern "system" fn kb_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    }
    let Some(shared) = SHARED.get() else {
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    };
    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    if kb.dwExtraInfo == TAKT_EXTRA_INFO || (kb.flags.0 & LLKHF_INJECTED.0) != 0 {
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    }

    let msg = wparam.0 as u32;
    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    let vk = kb.vkCode;
    let sc = kb.scanCode;

    // Track physical Alt keys so synthetic Alt-UP during send_ctrl_vk_sc doesn't break chained chords (Alt+A -> Alt+C -> Alt+V)
    if vk == VK_LMENU.0 as u32 {
        LALT_HELD = is_down;
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    }
    if vk == VK_RMENU.0 as u32 {
        RALT_HELD = is_down;
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    }

    // Suppress matching key-up for any keydown we previously remapped/swallowed
    if is_up && (sc as usize) < SUPPRESSED_SC_LEN && SUPPRESSED_SC[sc as usize] {
        SUPPRESSED_SC[sc as usize] = false;
        return LRESULT(1);
    }

    let alt = LALT_HELD || RALT_HELD || key_down(VK_MENU.0);
    let ctrl = key_down(VK_CONTROL.0);
    let shift = key_down(VK_SHIFT.0);
    let win = key_down(VK_LWIN.0) || key_down(VK_RWIN.0);

    // Track clean double Left Shift tap (ignores auto-repeat and any intervening keys)
    if is_down && vk == VK_LSHIFT.0 as u32 {
        if !LSHIFT_HELD {
            LSHIFT_HELD = true;
            LSHIFT_CLEAN = true;
        }
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    }
    if is_up && vk == VK_LSHIFT.0 as u32 {
        let was_clean = LSHIFT_CLEAN;
        LSHIFT_HELD = false;
        LSHIFT_CLEAN = false;
        if was_clean && !alt && !ctrl && !win {
            let double_ms = shared
                .cfg
                .try_read()
                .ok()
                .map(|c| c.layout.double_lshift_ms)
                .unwrap_or(420);
            let now = kb.time;
            if LAST_LSHIFT_UP_MS != 0 && now.wrapping_sub(LAST_LSHIFT_UP_MS) <= double_ms as u32 {
                LAST_LSHIFT_UP_MS = 0;
                push_action(shared, TaktAction::ManualConvertLastWord);
            } else {
                LAST_LSHIFT_UP_MS = now;
            }
        } else {
            LAST_LSHIFT_UP_MS = 0;
        }
        return CallNextHookEx(KB_HOOK, code, wparam, lparam);
    }

    if is_down {
        LSHIFT_CLEAN = false;
        LAST_LSHIFT_UP_MS = 0;

        // Dismiss open Look Up card on Esc (swallowed) or any non-modifier keypress (passed through).
        if crate::lookup_card::is_open() {
            let is_mod = matches!(
                vk as u16,
                x if x == VK_CONTROL.0
                    || x == VK_LCONTROL.0
                    || x == VK_RCONTROL.0
                    || x == VK_SHIFT.0
                    || x == VK_LSHIFT.0
                    || x == VK_RSHIFT.0
                    || x == VK_MENU.0
                    || x == VK_LMENU.0
                    || x == VK_RMENU.0
                    || x == VK_LWIN.0
                    || x == VK_RWIN.0
            );
            if vk == VK_ESCAPE.0 as u32 {
                suppress_sc(sc);
                push_action(shared, TaktAction::DismissLookUp);
                return LRESULT(1);
            } else if !is_mod {
                push_action(shared, TaktAction::DismissLookUp);
            }
        }
        if vk == VK_ESCAPE.0 as u32 && crate::tote::is_open() && !crate::tote::is_dragging() {
            suppress_sc(sc);
            push_action(shared, TaktAction::DismissTote);
            return LRESULT(1);
        }
        if vk == VK_ESCAPE.0 as u32 && crate::swipe_stage::is_stage_visible() {
            suppress_sc(sc);
            push_action(shared, TaktAction::CancelSwipeStage);
            return LRESULT(1);
        }

        // Zero-allocation Arc snapshot (no Vec clones inside WH_KEYBOARD_LL!)
        let cfg = match shared.cfg.try_read() {
            Ok(g) => Arc::clone(&*g),
            Err(_) => return CallNextHookEx(KB_HOOK, code, wparam, lparam),
        };

        // Leave Alt+Space, Alt+1..7, Alt+Tab, bare Win, Win+V, and *+PrintScreen untouched!
        if vk == VK_SPACE.0 as u32 && alt {
            return CallNextHookEx(KB_HOOK, code, wparam, lparam);
        }

        // MyASUS F12 guard
        if cfg.guards.block_myasus_f12 && vk == VK_F12.0 as u32 && !alt && !ctrl && !win {
            push_action(shared, TaktAction::GuardMyAsus);
        }

        // Copilot key (Win+Shift+F23) -> entire line layout convert
        if vk == VK_F23.0 as u32 && win && shift {
            suppress_sc(sc);
            push_action(shared, TaktAction::ManualConvertLine);
            return LRESULT(1);
        }

        // Pause / Shift+Pause -> manual layout convert
        if vk == VK_PAUSE.0 as u32 && !alt && !ctrl && !win {
            suppress_sc(sc);
            push_action(
                shared,
                if shift {
                    TaktAction::ManualConvertLine
                } else {
                    TaktAction::ManualConvertLastWord
                },
            );
            return LRESULT(1);
        }

        // Win+E -> Arke, Win+Shift+E -> Explorer
        if win && !alt && !ctrl && sc == 0x12 {
            if shift && cfg.files.win_shift_e_explorer {
                suppress_sc(sc);
                push_action(shared, TaktAction::LaunchExplorer);
                return LRESULT(1);
            } else if !shift && !cfg.files.win_e_target.trim().is_empty() {
                suppress_sc(sc);
                push_action(shared, TaktAction::LaunchArke);
                return LRESULT(1);
            }
        }

        // Alt+Shift+N -> QuickNoteGlass toggle
        if alt && shift && !ctrl && !win && sc == 0x31 {
            suppress_sc(sc);
            push_action(shared, TaktAction::QuickNoteToggle);
            return LRESULT(1);
        }

        // Win+Alt+D -> OLED Focus Dimmer toggle
        if win && alt && !ctrl && !shift && sc == 0x20 {
            suppress_sc(sc);
            push_action(shared, TaktAction::ToggleFocusDimmer);
            return LRESULT(1);
        }

        // Alt+Shift+L -> Look Up (keyboard fallback for 3-finger tap)
        if alt && shift && !ctrl && !win && sc == 0x26 {
            suppress_sc(sc);
            push_action(shared, TaktAction::TriggerLookUp);
            return LRESULT(1);
        }

        // Alt+Shift+T -> Tote glass shelf toggle
        if alt && shift && !ctrl && !win && sc == 0x14 {
            suppress_sc(sc);
            push_action(shared, TaktAction::ToggleTote);
            return LRESULT(1);
        }

        // Alt+Shift+4 -> Win+Shift+S snip
        if alt && shift && !ctrl && !win && vk == b'4' as u32 {
            suppress_sc(sc);
            push_action(shared, TaktAction::WinShiftS);
            return LRESULT(1);
        }

        // File manager path copy: Alt+Shift+C (Windows) / Ctrl+Alt+Shift+C (WSL)
        if cfg.files.path_copy_shortcuts && alt && shift && !win && sc == 0x2E {
            let ctx = foreground_context_fast();
            if is_file_manager(&ctx) {
                suppress_sc(sc);
                push_action(shared, TaktAction::CopyPaths { as_wsl: ctrl });
                return LRESULT(1);
            }
        }

        // Smart #32770 dialog jump: Alt+Shift+V
        if cfg.files.smart_dialog_jump && alt && shift && !ctrl && !win && sc == 0x2F {
            let ctx = foreground_context_fast();
            if is_dialog_32770(&ctx) {
                suppress_sc(sc);
                push_action(shared, TaktAction::SmartDialogJump);
                return LRESULT(1);
            }
        }

        if cfg.macos_keys.enabled && alt && !ctrl && !shift && !win {
            // Alt+Q -> close (or minimize protected app)
            if sc == 0x10 {
                suppress_sc(sc);
                push_action(shared, TaktAction::AltQ);
                return LRESULT(1);
            }
            // Protect Hiddify from Alt+F4
            if vk == VK_F4.0 as u32 {
                let ctx = foreground_context_fast();
                if cfg.is_protected_from_close(&ctx.exe_name) {
                    suppress_sc(sc);
                    push_action(shared, TaktAction::AltQ);
                    return LRESULT(1);
                }
            }
            // macOS Alt+C/V/X/Z/Y/A/S/F/T/W/R/N/P
            if let Some((mvk, msc)) = mac_ctrl_scancode_vk(sc) {
                suppress_sc(sc);
                push_action(shared, TaktAction::CtrlVkSc(mvk, msc));
                return LRESULT(1);
            }
            // Stress mark (Alt + physical quote / Э)
            if cfg.macos_keys.stress_mark_alt_quote && sc == 0x28 {
                suppress_sc(sc);
                push_action(shared, TaktAction::StressMark);
                return LRESULT(1);
            }
            // Navigation arrows
            if cfg.macos_keys.alt_arrows_nav {
                if vk == VK_LEFT.0 as u32 {
                    suppress_sc(sc);
                    push_action(shared, TaktAction::SendVk(0x24)); // Home
                    return LRESULT(1);
                }
                if vk == VK_RIGHT.0 as u32 {
                    suppress_sc(sc);
                    push_action(shared, TaktAction::SendVk(0x23)); // End
                    return LRESULT(1);
                }
                if vk == VK_UP.0 as u32 {
                    suppress_sc(sc);
                    push_action(shared, TaktAction::CtrlVk(0x24)); // Ctrl+Home
                    return LRESULT(1);
                }
                if vk == VK_DOWN.0 as u32 {
                    suppress_sc(sc);
                    push_action(shared, TaktAction::CtrlVk(0x23)); // Ctrl+End
                    return LRESULT(1);
                }
            }
            // Telegram Alt+Enter -> Ctrl+Enter
            if cfg.macos_keys.telegram_alt_enter && vk == VK_RETURN.0 as u32 {
                let ctx = foreground_context_fast();
                if ctx.exe_name.eq_ignore_ascii_case("Telegram.exe") {
                    suppress_sc(sc);
                    push_action(shared, TaktAction::CtrlVk(VK_RETURN.0));
                    return LRESULT(1);
                }
            }
        }

        // --- Typing buffer for hotstrings & offline auto-switch ---
        if ctrl || alt || win {
            if let Ok(mut b) = shared.buffer.try_lock() {
                b.clear();
            }
            return CallNextHookEx(KB_HOOK, code, wparam, lparam);
        }

        if vk == VK_BACK.0 as u32 {
            if let Ok(mut b) = shared.buffer.try_lock() {
                b.pop_char();
            }
            return CallNextHookEx(KB_HOOK, code, wparam, lparam);
        }

        // Clear word buffer on cursor navigation / editing jumps
        if vk == VK_LEFT.0 as u32
            || vk == VK_RIGHT.0 as u32
            || vk == VK_UP.0 as u32
            || vk == VK_DOWN.0 as u32
            || vk == VK_HOME.0 as u32
            || vk == VK_END.0 as u32
            || vk == VK_DELETE.0 as u32
            || vk == VK_ESCAPE.0 as u32
            || vk == VK_PRIOR.0 as u32
            || vk == VK_NEXT.0 as u32
        {
            if let Ok(mut b) = shared.buffer.try_lock() {
                b.clear();
            }
            return CallNextHookEx(KB_HOOK, code, wparam, lparam);
        }

        let ctx = foreground_context_fast();
        let ch_opt = translate_printable_char(vk, sc, shift, ctx.tid);

        if let Some(delim) = is_word_delimiter(vk, ch_opt) {
            let (word, prev_space_word) = shared
                .buffer
                .try_lock()
                .ok()
                .map(|mut b| b.commit_word_with_prev(Some(delim)))
                .unwrap_or_default();

            if !word.is_empty() && !is_focused_password_control(ctx.tid) {
                // 1) Hotstrings run anywhere except password fields (delimiter is swallowed by LRESULT(1))
                if let Some(rule) = match_hotstring(&word, &cfg.hotstrings.rules) {
                    push_action(
                        shared,
                        TaktAction::Hotstring {
                            backspaces: word.chars().count(),
                            replacement: rule.replacement.clone(),
                            trailing: delim,
                        },
                    );
                    return LRESULT(1);
                }

                // 2) Smart offline auto-switch + CapsLock inversion fix
                if cfg.layout.auto_switch
                    && !ctx.is_fullscreen
                    && !cfg.is_excluded_exe(&ctx.exe_name)
                    && matches!(delim, ' ' | '\r' | '!' | '?' | ')')
                {
                    let exc_guard = shared.exceptions.try_lock().ok();
                    let decision = classify_word(&word, cfg.layout.min_word_len, |w| {
                        exc_guard.as_ref().is_some_and(|e| e.contains(w))
                    });
                    match decision {
                        AutoDecision::SwitchToRu(conv) => {
                            let (raw, converted) = match prev_space_word {
                                Some(prev_raw)
                                    if !exc_guard.as_ref().is_some_and(|e| e.contains(&prev_raw)) =>
                                {
                                    if let Some(prev_ru) =
                                        takt_lang::convert_preceding_ru_short_word(&prev_raw)
                                    {
                                        (format!("{prev_raw} {word}"), format!("{prev_ru} {conv}"))
                                    } else {
                                        (word, conv)
                                    }
                                }
                                _ => (word, conv),
                            };
                            push_action(
                                shared,
                                TaktAction::AutoSwitch {
                                    hwnd: ctx.hwnd,
                                    raw,
                                    converted,
                                    target_is_ru: true,
                                    trailing: delim,
                                },
                            );
                            return LRESULT(1);
                        }
                        AutoDecision::SwitchToEn(conv) => {
                            push_action(
                                shared,
                                TaktAction::AutoSwitch {
                                    hwnd: ctx.hwnd,
                                    raw: word,
                                    converted: conv,
                                    target_is_ru: false,
                                    trailing: delim,
                                },
                            );
                            return LRESULT(1);
                        }
                        AutoDecision::FixCapsLock(fixed) => {
                            if cfg.layout.fix_capslock_inversion {
                                push_action(
                                    shared,
                                    TaktAction::FixCapsLock {
                                        hwnd: ctx.hwnd,
                                        raw: word,
                                        fixed,
                                        trailing: delim,
                                    },
                                );
                                return LRESULT(1);
                            }
                        }
                        AutoDecision::Keep => {}
                    }
                }
            }
            return CallNextHookEx(KB_HOOK, code, wparam, lparam);
        }

        if let Some(ch) = ch_opt {
            if let Ok(mut b) = shared.buffer.try_lock() {
                b.push_char(ch);
            }
        }
    }

    CallNextHookEx(KB_HOOK, code, wparam, lparam)
}

unsafe extern "system" fn ms_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(MS_HOOK, code, wparam, lparam);
    }
    let Some(shared) = SHARED.get() else {
        return CallNextHookEx(MS_HOOK, code, wparam, lparam);
    };
    let msg = wparam.0 as u32;
    if crate::lookup_card::is_open()
        && matches!(
            msg,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL
        )
    {
        let pt = (&*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
        if msg == WM_MOUSEWHEEL
            || msg == WM_RBUTTONDOWN
            || !crate::lookup_card::contains_point(pt.x, pt.y)
        {
            // Never swallow mouse events so clicking outside interacts immediately on first click!
            push_action(shared, TaktAction::DismissLookUp);
        }
    }
    if crate::tote::is_open()
        && !crate::tote::is_dragging()
        && matches!(
            msg,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL
        )
    {
        let pt = (&*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
        if !crate::tote::contains_point(pt.x, pt.y) {
            // Never swallow mouse events so clicking outside interacts immediately on first click!
            push_action(shared, TaktAction::DismissTote);
        }
    }
    if msg == WM_LBUTTONDOWN {
        LSHIFT_CLEAN = false;
        LAST_LSHIFT_UP_MS = 0;
        if let Ok(mut b) = shared.buffer.try_lock() {
            b.clear();
        }
        let alt = LALT_HELD || RALT_HELD || key_down(VK_MENU.0);
        let ctrl = key_down(VK_CONTROL.0);
        let shift = key_down(VK_SHIFT.0);
        let win = key_down(VK_LWIN.0) || key_down(VK_RWIN.0);
        if alt && !ctrl && !shift && !win {
            let (alt_path, browser_alt) = shared
                .cfg
                .try_read()
                .ok()
                .map(|c| {
                    (
                        c.files.alt_click_open_path,
                        c.macos_keys.enabled && c.macos_keys.browser_alt_click,
                    )
                })
                .unwrap_or((false, false));
            if alt_path || browser_alt {
                let pt = (&*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
                let ctx = foreground_context_fast();
                if is_browser_exe(&ctx.exe_name) {
                    if alt_path && browser_alt {
                        push_action(
                            shared,
                            TaktAction::AltClickPath {
                                x: pt.x,
                                y: pt.y,
                                browser_fallback: true,
                            },
                        );
                        return LRESULT(1);
                    } else if browser_alt {
                        push_action(shared, TaktAction::BrowserCtrlClick);
                        return LRESULT(1);
                    }
                } else if alt_path {
                    push_action(
                        shared,
                        TaktAction::AltClickPath {
                            x: pt.x,
                            y: pt.y,
                            browser_fallback: false,
                        },
                    );
                }
            }
        }
    }
    CallNextHookEx(MS_HOOK, code, wparam, lparam)
}

pub fn install_hooks(shared: Arc<HookShared>) -> Result<(), String> {
    let _ = SHARED.set(shared);
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let kh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook_proc), hinst, 0)
            .map_err(|e| format!("SetWindowsHookExW(KB): {e}"))?;
        KB_HOOK = kh;
        let mh = SetWindowsHookExW(WH_MOUSE_LL, Some(ms_hook_proc), hinst, 0)
            .map_err(|e| format!("SetWindowsHookExW(MS): {e}"))?;
        MS_HOOK = mh;
    }
    Ok(())
}

pub fn uninstall_hooks() {
    unsafe {
        if !KB_HOOK.0.is_null() {
            let _ = UnhookWindowsHookEx(KB_HOOK);
            KB_HOOK = HHOOK(std::ptr::null_mut());
        }
        if !MS_HOOK.0.is_null() {
            let _ = UnhookWindowsHookEx(MS_HOOK);
            MS_HOOK = HHOOK(std::ptr::null_mut());
        }
    }
}

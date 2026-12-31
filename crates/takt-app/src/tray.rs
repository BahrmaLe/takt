use crate::focus_dimmer;
use crate::hooks::{self, HookShared, TaktAction, WM_TAKT_ACTION};
use crate::log::log_line;
use crate::lookup_card;
use crate::sound::{self, SoundCue};
use crate::strip_hud;
use crate::swipe_stage::{self, ExposeMode};
use crate::toast::show_toast_at;
use crate::tote;
use crate::tray_menu;
use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use takt_core::{config_path, exceptions_path, ExceptionStore, TaktConfig};
use takt_lang::TypedWordBuffer;
use takt_win::{
    build_loading_card, copy_selected_paths, enumerate_switchable_apps, evaluate_offline_lookup,
    extract_token_at_cursor, foreground_context, foreground_context_fast, is_active_layout_ru,
    is_launcher_exe, is_telegram_media_viewer_foreground, jump_dialog_to_path,
    kill_myasus_if_f12_triggered, launch_shell_target, open_folder_in_arke,
    register_touchpad_raw_input, replace_in_place, resolve_path_at_point, send_alt_f4,
    send_ctrl_click, send_ctrl_vk, send_ctrl_vk_sc, send_ctrl_wheel, send_unicode_text, send_vk,
    send_win_shift_s, signal_quicknote, switch_window_layout, translate_en_ru_online,
    trim_working_set, turn_off_capslock_if_on, GestureAxis, GestureUpdate, HotCornerState,
    LookupCard, SpatialAppStrip, TopRightHotCornerState, TouchpadEngine,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateIconIndirect, CreateWindowExW, DefWindowProcW,
    DeregisterShellHookWindow, DestroyIcon, DestroyWindow, GetForegroundWindow, GetWindowLongPtrW,
    KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterShellHookWindow,
    RegisterWindowMessageW, SendMessageW, SetTimer, SetWindowLongPtrW, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HICON, ICONINFO, ICON_BIG, ICON_SMALL, IDC_ARROW, MSGFLT_ALLOW,
    SW_MINIMIZE, SW_SHOWNORMAL, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION,
    WM_INPUT, WM_LBUTTONUP, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETICON, WM_TIMER, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};

pub const HOST_CLASS: PCWSTR = w!("TaktHostWindowClass");
pub const WM_TAKT_TRAY: u32 = WM_APP + 30;
pub const WM_TAKT_TOGGLE_AUTO: u32 = WM_APP + 32;
pub const WM_TAKT_RELOAD: u32 = WM_APP + 33;
pub const WM_TAKT_QUIT: u32 = WM_APP + 34;
pub const WM_TAKT_LOOKUP_READY: u32 = WM_APP + 35;
pub const WM_TAKT_TOAST: u32 = WM_APP + 36;

pub(crate) const CMD_TOGGLE_AUTO: usize = 301;
pub(crate) const CMD_TOGGLE_SOUND: usize = 302;
pub(crate) const CMD_TOGGLE_TOUCHPAD: usize = 307;
pub(crate) const CMD_TOGGLE_DIMMER: usize = 308;
pub(crate) const CMD_OPEN_TOTE: usize = 309;
pub(crate) const CMD_EXCEPTIONS: usize = 303;
pub(crate) const CMD_CONFIG: usize = 304;
pub(crate) const CMD_RELOAD: usize = 305;
pub(crate) const CMD_QUIT: usize = 306;

const HOT_CORNER_TIMER_ID: usize = 9;
const HSHELL_WINDOWCREATED: usize = 1;
const WM_DISPLAYCHANGE_MSG: u32 = 0x007E;
const WM_INPUT_DEVICE_CHANGE_MSG: u32 = 0x00FE;
const WM_POWERBROADCAST_MSG: u32 = 0x0218;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static SHELL_HOOK_MSG: AtomicU32 = AtomicU32::new(0);

fn reattach_touchpad(hwnd: HWND, st: &mut HostState, reason: &str) {
    st.touchpad.reset_for_device_change();
    let ok = register_touchpad_raw_input(hwnd);
    log_line(&format!("touchpad: re-register ({reason}): ok={ok}"));
}
enum LookupMsg {
    Show {
        gen: u64,
        card: LookupCard,
        x: i32,
        y: i32,
    },
    Update {
        gen: u64,
        card: LookupCard,
    },
    Empty {
        gen: u64,
        token: Option<String>,
    },
}

static LOOKUP_GEN: AtomicU64 = AtomicU64::new(0);
static LOOKUP_QUEUE: Mutex<VecDeque<LookupMsg>> = Mutex::new(VecDeque::new());
static TOAST_QUEUE: Mutex<VecDeque<(String, bool, String)>> = Mutex::new(VecDeque::new());

fn post_toast(host_hwnd_raw: isize, text: String, is_warning: bool, pos: String) {
    if let Ok(mut q) = TOAST_QUEUE.lock() {
        q.push_back((text, is_warning, pos));
    }
    unsafe {
        let _ = PostMessageW(
            HWND(host_hwnd_raw as *mut _),
            WM_TAKT_TOAST,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn post_lookup_msg(host_hwnd_raw: isize, msg: LookupMsg) {
    if let Ok(mut q) = LOOKUP_QUEUE.lock() {
        q.push_back(msg);
    }
    unsafe {
        let _ = PostMessageW(
            HWND(host_hwnd_raw as *mut _),
            WM_TAKT_LOOKUP_READY,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn spawn_lookup(host_hwnd_raw: isize) {
    let gen = LOOKUP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let Some((tok, x, y)) = extract_token_at_cursor() else {
            if LOOKUP_GEN.load(Ordering::SeqCst) == gen {
                post_lookup_msg(host_hwnd_raw, LookupMsg::Empty { gen, token: None });
            }
            return;
        };
        if LOOKUP_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        if let Some(card) = evaluate_offline_lookup(&tok) {
            post_lookup_msg(host_hwnd_raw, LookupMsg::Show { gen, card, x, y });
            return;
        }
        if let Some(loading) = build_loading_card(&tok) {
            post_lookup_msg(
                host_hwnd_raw,
                LookupMsg::Show {
                    gen,
                    card: loading,
                    x,
                    y,
                },
            );
            let card = translate_en_ru_online(&tok).unwrap_or_else(|| LookupCard {
                query: tok.clone(),
                badge: "LOOKUP".to_string(),
                headline: tok.clone(),
                detail: "Offline \u{2014} translation unavailable".to_string(),
                copy_value: tok,
                color_rgb: None,
            });
            if LOOKUP_GEN.load(Ordering::SeqCst) == gen {
                post_lookup_msg(host_hwnd_raw, LookupMsg::Update { gen, card });
            }
        } else if LOOKUP_GEN.load(Ordering::SeqCst) == gen {
            post_lookup_msg(
                host_hwnd_raw,
                LookupMsg::Empty {
                    gen,
                    token: Some(tok),
                },
            );
        }
    });
}

fn toggle_focus_dimmer(st: &HostState) {
    let mut updated = (*st.shared.cfg_snapshot()).clone();
    updated.focus_dimmer.enabled = !updated.focus_dimmer.enabled;
    let now_on = updated.focus_dimmer.enabled;
    let op = updated.focus_dimmer.opacity;
    let pos = updated.layout.toast_position.clone();
    let _ = updated.save_default();
    if let Ok(mut cfg) = st.shared.cfg.write() {
        *cfg = Arc::new(updated);
    }
    focus_dimmer::sync(
        now_on,
        op,
        swipe_stage::is_stage_visible()
            || tote::is_open()
            || lookup_card::is_open()
            || tray_menu::is_open(),
    );
    show_toast_at(
        if now_on {
            "OLED Focus Dimmer: ВКЛ"
        } else {
            "OLED Focus Dimmer: ВЫКЛ"
        },
        !now_on,
        &pos,
    );
}

struct HostState {
    shared: Arc<HookShared>,
    icon_active: HICON,
    icon_paused: HICON,
    hot_corner: HotCornerState,
    top_right_corner: TopRightHotCornerState,
    idle_ticks: u32,
    last_fg_hwnd: isize,
    last_fg_exe: String,
    app_layouts: HashMap<String, bool>,
    touchpad: TouchpadEngine,
    app_strip: SpatialAppStrip,
}

fn is_transient_shell_app(exe: &str, class_name: &str) -> bool {
    exe.is_empty()
        || exe.eq_ignore_ascii_case("takt.exe")
        || exe.eq_ignore_ascii_case("luch.exe")
        || exe.eq_ignore_ascii_case("kadr.exe")
        || exe.eq_ignore_ascii_case("QuickNoteGlass.exe")
        || exe.eq_ignore_ascii_case("smooth.exe")
        || matches!(class_name, "Shell_TrayWnd" | "Progman" | "WorkerW")
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

const ICON_SIZE: i32 = 64;

fn blend_over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    if sa <= 0.0 {
        return dst;
    }
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0.0; 4];
    }
    let inv = 1.0 - sa;
    [
        (src[0] * sa + dst[0] * da * inv) / out_a,
        (src[1] * sa + dst[1] * da * inv) / out_a,
        (src[2] * sa + dst[2] * da * inv) / out_a,
        out_a,
    ]
}

fn sdf_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn sdf_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq > 1e-5 {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (ax + vx * t);
    let dy = py - (ay + vy * t);
    (dx * dx + dy * dy).sqrt()
}

fn render_takt_icon_bgra(paused: bool) -> Vec<u32> {
    let s = ICON_SIZE;
    let mut pixels = vec![0u32; (s * s) as usize];

    for y in 0..s {
        for x in 0..s {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            let d_cap = sdf_round_rect(px, py, 32.0, 32.0, 28.0, 25.0, 14.0);
            let mut acc = [0.0; 4];

            // Dark translucent slate keycap body (#141923, alpha 235)
            let cap_a = (0.5 - d_cap).clamp(0.0, 1.0) * (235.0 / 255.0);
            if cap_a > 0.0 {
                acc = blend_over(acc, [0.078, 0.098, 0.137, cap_a]);
            }

            // Crisp 2.6px colored rim inside outer keycap edge
            let d_rim = (d_cap + 1.3).abs() - 1.3;
            let rim_a = (0.5 - d_rim).clamp(0.0, 1.0);
            if rim_a > 0.0 {
                let rim_col = if paused {
                    [0.961, 0.620, 0.043, rim_a * 0.92] // #F59E0B Warm Amber
                } else {
                    let t = (px / 64.0).clamp(0.0, 1.0);
                    [
                        0.376 + (0.506 - 0.376) * t,
                        0.647 + (0.549 - 0.647) * t,
                        0.980 + (0.973 - 0.980) * t,
                        rim_a * 0.92,
                    ] // #60A5FA -> #818CF8
                };
                acc = blend_over(acc, rim_col);
            }

            // Glyph inside keycap: Pause bars (paused) or bold opposing swap arrows ⇄ (active)
            let d_glyph = if paused {
                let b1 = sdf_round_rect(px, py, 24.5, 32.0, 3.5, 12.0, 3.0);
                let b2 = sdf_round_rect(px, py, 39.5, 32.0, 3.5, 12.0, 3.0);
                b1.min(b2)
            } else {
                // Top arrow pointing right
                let t_shaft = sdf_segment(px, py, 15.0, 23.0, 45.0, 23.0) - 2.5;
                let t_h1 = sdf_segment(px, py, 38.0, 16.0, 48.0, 23.0) - 2.5;
                let t_h2 = sdf_segment(px, py, 38.0, 30.0, 48.0, 23.0) - 2.5;
                // Bottom arrow pointing left
                let b_shaft = sdf_segment(px, py, 49.0, 41.0, 19.0, 41.0) - 2.5;
                let b_h1 = sdf_segment(px, py, 26.0, 34.0, 16.0, 41.0) - 2.5;
                let b_h2 = sdf_segment(px, py, 26.0, 48.0, 16.0, 41.0) - 2.5;
                t_shaft.min(t_h1).min(t_h2).min(b_shaft).min(b_h1).min(b_h2)
            };

            let glyph_a = (0.5 - d_glyph).clamp(0.0, 1.0);
            if glyph_a > 0.0 {
                let g_col = if paused {
                    [0.984, 0.749, 0.141, glyph_a] // bright amber #FBBF24
                } else {
                    let t = (px / 64.0).clamp(0.0, 1.0);
                    [
                        0.450 + (0.580 - 0.450) * t,
                        0.720 + (0.620 - 0.720) * t,
                        1.0,
                        glyph_a,
                    ] // electric sky -> indigo
                };
                acc = blend_over(acc, g_col);
            }

            let a_u8 = (acc[3].clamp(0.0, 1.0) * 255.0).round() as u32;
            pixels[(y * s + x) as usize] = if a_u8 == 0 {
                0
            } else {
                let r_u8 = (acc[0].clamp(0.0, 1.0) * 255.0).round() as u32;
                let g_u8 = (acc[1].clamp(0.0, 1.0) * 255.0).round() as u32;
                let b_u8 = (acc[2].clamp(0.0, 1.0) * 255.0).round() as u32;
                (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8
            };
        }
    }
    pixels
}

fn create_takt_icon(paused: bool) -> HICON {
    let s = ICON_SIZE;
    let pixels = render_takt_icon_bgra(paused);

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: s,
                biHeight: -s,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [Default::default(); 1],
        };
        let dc = CreateCompatibleDC(None);
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let color_bmp: HBITMAP = match CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(_) => {
                let _ = DeleteDC(dc);
                return HICON(std::ptr::null_mut());
            }
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr() as *const u8, bits as *mut u8, pixels.len() * 4);
        }
        let mask_bytes = vec![0u8; ((s * s) / 8) as usize];
        let mask_bmp = CreateBitmap(s, s, 1, 1, Some(mask_bytes.as_ptr() as *const _));
        let _ = SelectObject(dc, HGDIOBJ::default());
        let _ = DeleteDC(dc);
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info).unwrap_or(HICON(std::ptr::null_mut()));
        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        icon
    }
}

fn register_tray_icon(hwnd: HWND, icon: HICON, auto_on: bool) -> bool {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TAKT_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        let tip_txt = if auto_on {
            "Takt — Layout Auto-Switch ON"
        } else {
            "Takt — Layout Auto-Switch PAUSED"
        };
        let tip = wide_null(tip_txt);
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            true
        } else {
            Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
        }
    }
}

fn update_tray_state(st: &HostState, hwnd: HWND) {
    let auto_on = st.shared.cfg_snapshot().layout.auto_switch;
    let icon = if auto_on { st.icon_active } else { st.icon_paused };
    let _ = register_tray_icon(hwnd, icon, auto_on);
}

fn shell_open(target: &str) {
    let w = wide_null(target);
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(w.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

fn process_action(st: &HostState, act: TaktAction) {
    let cfg = st.shared.cfg_snapshot();
    match act {
        TaktAction::CtrlVkSc(vk, sc) => send_ctrl_vk_sc(vk, sc),
        TaktAction::SendVk(vk) => send_vk(vk),
        TaktAction::CtrlVk(vk) => send_ctrl_vk(vk),
        TaktAction::AltQ => {
            let ctx = foreground_context();
            if cfg.is_protected_from_close(&ctx.exe_name) {
                unsafe {
                    let _ = ShowWindow(HWND(ctx.hwnd as *mut _), SW_MINIMIZE);
                }
            } else {
                send_alt_f4();
            }
        }
        TaktAction::WinShiftS => send_win_shift_s(),
        TaktAction::StressMark => send_unicode_text("\u{0301}"),
        TaktAction::BrowserCtrlClick => send_ctrl_click(),
        TaktAction::AltClickPath {
            x,
            y,
            browser_fallback,
        } => {
            let win_e_target = cfg.files.win_e_target.clone();
            let toast_on = cfg.layout.toast_enabled;
            let toast_pos = cfg.layout.toast_position.clone();
            let host_hwnd_raw = st.shared.host_hwnd;
            std::thread::spawn(move || {
                if let Some(dir) = resolve_path_at_point(x, y, browser_fallback) {
                    if open_folder_in_arke(&dir, &win_e_target) {
                        sound::play(SoundCue::Action);
                        if toast_on {
                            let label = dir
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| dir.to_string_lossy().into_owned());
                            post_toast(host_hwnd_raw, format!("Arke → {label}"), false, toast_pos);
                        }
                        log_line(&format!("alt+click -> Arke: {}", dir.display()));
                    }
                } else if browser_fallback {
                    send_ctrl_click();
                }
            });
        }
        TaktAction::LaunchArke => launch_shell_target(&cfg.files.win_e_target),
        TaktAction::LaunchExplorer => launch_shell_target("explorer.exe"),
        TaktAction::CopyPaths { as_wsl } => {
            let ctx = foreground_context();
            let toast_on = cfg.layout.toast_enabled;
            let toast_pos = cfg.layout.toast_position.clone();
            let host_hwnd_raw = st.shared.host_hwnd;
            std::thread::spawn(move || {
                if let Some(msg) = copy_selected_paths(&ctx, as_wsl) {
                    sound::play(SoundCue::Action);
                    if toast_on {
                        post_toast(host_hwnd_raw, msg, false, toast_pos);
                    }
                }
            });
        }
        TaktAction::SmartDialogJump => {
            let ctx = foreground_context();
            let toast_on = cfg.layout.toast_enabled;
            let toast_pos = cfg.layout.toast_position.clone();
            let host_hwnd_raw = st.shared.host_hwnd;
            std::thread::spawn(move || {
                if let Some(msg) = jump_dialog_to_path(HWND(ctx.hwnd as *mut _)) {
                    sound::play(SoundCue::Action);
                    if toast_on {
                        post_toast(host_hwnd_raw, msg, false, toast_pos);
                    }
                } else if toast_on {
                    post_toast(host_hwnd_raw, "Нет пути в буфере".to_string(), true, toast_pos);
                }
            });
        }
        TaktAction::QuickNoteToggle => {
            signal_quicknote(
                r"Local\QuickNoteGlass_Toggle",
                &cfg.guards.quicknote_exe,
                "--toggle",
            );
        }
        TaktAction::ToggleFocusDimmer => {
            toggle_focus_dimmer(st);
        }
        TaktAction::TriggerLookUp => {
            if !swipe_stage::is_stage_visible() {
                lookup_card::close();
                spawn_lookup(st.shared.host_hwnd);
            }
        }
        TaktAction::DismissLookUp => {
            lookup_card::close();
        }
        TaktAction::ToggleTote => {
            focus_dimmer::hide();
            tote::open_or_toggle(
                &cfg.guards.tote_dirs,
                &cfg.files.win_e_target,
                &cfg.layout.toast_position,
            );
        }
        TaktAction::DismissTote => {
            tote::close();
        }
        TaktAction::CancelSwipeStage => {
            swipe_stage::cancel();
        }
        TaktAction::GuardMyAsus => {
            let _ = kill_myasus_if_f12_triggered();
        }
        TaktAction::AutoSwitch {
            hwnd,
            raw,
            converted,
            target_is_ru,
            trailing,
        } => {
            // Delimiter was swallowed by hooks.rs returning LRESULT(1), so erase ONLY `raw` (no +1!).
            let bs = raw.chars().count();
            replace_in_place(bs, &converted, Some(trailing));
            switch_window_layout(HWND(hwnd as *mut _), target_is_ru);
            if let Ok(mut b) = st.shared.buffer.lock() {
                b.record_auto_switch(raw.clone(), converted.clone(), target_is_ru, Some(trailing), now_ms());
            }
            sound::play(SoundCue::Switch);
            if cfg.layout.toast_enabled {
                show_toast_at(&format!("{raw} → {converted}"), false, &cfg.layout.toast_position);
            }
            log_line(&format!("autoswitch: {raw} -> {converted} (ru={target_is_ru})"));
        }
        TaktAction::FixCapsLock {
            hwnd: _hwnd,
            raw,
            fixed,
            trailing,
        } => {
            let bs = raw.chars().count();
            replace_in_place(bs, &fixed, Some(trailing));
            turn_off_capslock_if_on();
            if let Ok(mut b) = st.shared.buffer.lock() {
                b.record_auto_switch(raw.clone(), fixed.clone(), false, Some(trailing), now_ms());
            }
            sound::play(SoundCue::Switch);
            if cfg.layout.toast_enabled {
                show_toast_at(&format!("{raw} → {fixed}"), false, &cfg.layout.toast_position);
            }
            log_line(&format!("capslock_fix: {raw} -> {fixed}"));
        }
        TaktAction::Hotstring {
            backspaces,
            replacement,
            trailing,
        } => {
            replace_in_place(backspaces, &replacement, Some(trailing));
            sound::play(SoundCue::Action);
        }
        TaktAction::ManualConvertLastWord => {
            let undo = st
                .shared
                .buffer
                .lock()
                .ok()
                .and_then(|mut b| b.take_recent_undo(now_ms(), 6000));
            let ctx = foreground_context();
            let h = HWND(ctx.hwnd as *mut _);
            if let Some(last) = undo {
                // 1-tap Undo: revert word AND add to persistent whitelist!
                let bs = last.converted.chars().count() + usize::from(last.trailing.is_some());
                replace_in_place(bs, &last.raw, last.trailing);
                switch_window_layout(h, !last.target_is_ru);
                if let Ok(mut exc) = st.shared.exceptions.lock() {
                    exc.add_and_save(&last.raw);
                }
                sound::play(SoundCue::Undo);
                if cfg.layout.toast_enabled {
                    show_toast_at(&format!("Отменено → «{}» в исключения", last.raw), true, &cfg.layout.toast_position);
                }
                log_line(&format!("undo + whitelist: {}", last.raw));
                return;
            }

            let is_launcher = is_launcher_exe(&ctx.exe_name);
            let (buf_word, committed) = st
                .shared
                .buffer
                .lock()
                .ok()
                .map(|mut b| {
                    let w = b.take_word();
                    let c = if w.is_empty() { b.take_last_committed() } else { None };
                    (w, c)
                })
                .unwrap_or_default();

            if !buf_word.is_empty() && !is_launcher {
                let active_ru = takt_win::is_active_layout_ru(h);
                let conv = takt_lang::convert_string(&buf_word, active_ru);
                replace_in_place(buf_word.chars().count(), &conv.text, None);
                switch_window_layout(h, conv.target_is_ru);
                if let Ok(mut b) = st.shared.buffer.lock() {
                    b.set_last_committed(conv.text.clone(), None);
                }
                sound::play(SoundCue::Switch);
                if cfg.layout.toast_enabled {
                    show_toast_at(&format!("{buf_word} → {}", conv.text), false, &cfg.layout.toast_position);
                }
                log_line(&format!("manual_word(active): {buf_word} -> {}", conv.text));
            } else if let Some(c) = committed.filter(|_| !is_launcher) {
                let active_ru = takt_win::is_active_layout_ru(h);
                let conv = takt_lang::convert_string(&c.word, active_ru);
                let bs = c.word.chars().count() + usize::from(c.trailing.is_some());
                replace_in_place(bs, &conv.text, c.trailing);
                switch_window_layout(h, conv.target_is_ru);
                if let Ok(mut b) = st.shared.buffer.lock() {
                    b.set_last_committed(conv.text.clone(), c.trailing);
                }
                sound::play(SoundCue::Switch);
                if cfg.layout.toast_enabled {
                    show_toast_at(&format!("{} → {}", c.word, conv.text), false, &cfg.layout.toast_position);
                }
                log_line(&format!("manual_word(committed): {} -> {}", c.word, conv.text));
            } else {
                // Offload clipboard Sleep fallback off the WH_KEYBOARD_LL thread!
                let hwnd_raw = ctx.hwnd;
                let toast_on = cfg.layout.toast_enabled;
                let toast_pos = cfg.layout.toast_position.clone();
                let host_hwnd_raw = st.shared.host_hwnd;
                std::thread::spawn(move || {
                    if let Some(new_txt) =
                        takt_win::convert_line_via_clipboard(HWND(hwnd_raw as *mut _), false, is_launcher)
                    {
                        sound::play(SoundCue::Switch);
                        if toast_on {
                            post_toast(host_hwnd_raw, format!("→ {new_txt}"), false, toast_pos);
                        }
                        log_line(&format!("manual_word(clip): -> {new_txt}"));
                    }
                });
            }
        }
        TaktAction::ManualConvertLine => {
            let ctx = foreground_context();
            let hwnd_raw = ctx.hwnd;
            let is_launcher = is_launcher_exe(&ctx.exe_name);
            let toast_on = cfg.layout.toast_enabled;
            let toast_pos = cfg.layout.toast_position.clone();
            let host_hwnd_raw = st.shared.host_hwnd;
            std::thread::spawn(move || {
                if let Some(new_txt) =
                    takt_win::convert_line_via_clipboard(HWND(hwnd_raw as *mut _), true, is_launcher)
                {
                    sound::play(SoundCue::Switch);
                    if toast_on {
                        post_toast(host_hwnd_raw, format!("→ {new_txt}"), false, toast_pos);
                    }
                    log_line(&format!("manual_line(clip): -> {new_txt}"));
                }
            });
        }
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
        if !ptr.is_null() {
            update_tray_state(&*ptr, hwnd);
            log_line("TaskbarCreated -> refreshed tray icon");
        }
        return LRESULT(0);
    }

    let shell_msg = SHELL_HOOK_MSG.load(Ordering::Relaxed);
    if shell_msg != 0 && msg == shell_msg {
        if wparam.0 == HSHELL_WINDOWCREATED {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &*ptr;
                if st.shared.cfg_snapshot().guards.block_myasus_f12
                    && takt_win::handle_shell_window_created(HWND(lparam.0 as *mut _))
                {
                    log_line("guard: blocked F12 MyASUS popup");
                }
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_INPUT_DEVICE_CHANGE_MSG => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                // Never call RegisterRawInputDevices here: RIDEV_DEVNOTIFY re-emits
                // GIDC_ARRIVAL immediately on registration and would loop infinitely.
                let st = &mut *ptr;
                st.touchpad.reset_for_device_change();
                if wparam.0 == 1 || wparam.0 == 2 {
                    log_line(&format!("touchpad: device_change event={}", wparam.0));
                }
            }
            return LRESULT(0);
        }
        WM_POWERBROADCAST_MSG
            if wparam.0 == PBT_APMRESUMEAUTOMATIC || wparam.0 == PBT_APMRESUMESUSPEND =>
        {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                reattach_touchpad(hwnd, &mut *ptr, "power_resume");
            }
            return LRESULT(1);
        }
        WM_DISPLAYCHANGE_MSG => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                reattach_touchpad(hwnd, &mut *ptr, "display_change");
            }
        }
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        WM_TIMER if wparam.0 == HOT_CORNER_TIMER_ID => {
            swipe_stage::enforce_watchdog();
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let cfg = st.shared.cfg_snapshot();
                if cfg.guards.hot_corner_quicknote
                    && st.hot_corner.poll(cfg.guards.hot_corner_dwell_ms)
                {
                    signal_quicknote(
                        r"Local\QuickNoteGlass_Show",
                        &cfg.guards.quicknote_exe,
                        "--show",
                    );
                }
                if cfg.guards.hot_corner_tote
                    && !tote::is_open()
                    && !swipe_stage::is_stage_visible()
                    && st.top_right_corner.poll(cfg.guards.hot_corner_dwell_ms)
                {
                    focus_dimmer::hide();
                    tote::open_or_toggle(
                        &cfg.guards.tote_dirs,
                        &cfg.files.win_e_target,
                        &cfg.layout.toast_position,
                    );
                }

                let suppressed = swipe_stage::is_stage_visible()
                    || tote::is_open()
                    || tray_menu::is_open();
                focus_dimmer::sync(cfg.focus_dimmer.enabled, cfg.focus_dimmer.opacity, suppressed);

                // Per-app remembered / default layout tracking on window switch
                let fg_ctx = foreground_context_fast();
                if fg_ctx.hwnd != 0 && fg_ctx.hwnd != st.last_fg_hwnd {
                    if !is_transient_shell_app(&fg_ctx.exe_name, &fg_ctx.class_name) {
                        if st.last_fg_hwnd != 0 && !st.last_fg_exe.is_empty() {
                            let prev_ru = is_active_layout_ru(HWND(st.last_fg_hwnd as *mut _));
                            st.app_layouts
                                .insert(st.last_fg_exe.to_ascii_lowercase(), prev_ru);
                        }
                        let exe_low = fg_ctx.exe_name.to_ascii_lowercase();
                        let explicit_ru = cfg
                            .layout
                            .app_default_layouts
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(&exe_low))
                            .and_then(|(_, v)| match v.trim().to_ascii_lowercase().as_str() {
                                "ru" => Some(true),
                                "en" => Some(false),
                                _ => None,
                            });
                        let desired_ru = explicit_ru.or_else(|| {
                            if cfg.layout.remember_app_layout {
                                st.app_layouts.get(&exe_low).copied()
                            } else {
                                None
                            }
                        });
                        if let Some(target_ru) = desired_ru {
                            let target_hwnd = HWND(fg_ctx.hwnd as *mut _);
                            if is_active_layout_ru(target_hwnd) != target_ru {
                                switch_window_layout(target_hwnd, target_ru);
                            }
                        }
                        st.last_fg_hwnd = fg_ctx.hwnd;
                        st.last_fg_exe = fg_ctx.exe_name;
                    }
                }

                st.idle_ticks = st.idle_ticks.wrapping_add(1);
                if st.idle_ticks % 333 == 0
                    && !swipe_stage::is_stage_visible()
                    && !tote::is_open()
                    && !lookup_card::is_open()
                {
                    trim_working_set();
                }
            }
            return LRESULT(0);
        }
        WM_TAKT_ACTION => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &*ptr;
                loop {
                    let next = st.shared.queue.lock().ok().and_then(|mut q| q.pop_front());
                    match next {
                        Some(act) => process_action(st, act),
                        None => break,
                    }
                }
            }
            return LRESULT(0);
        }
        WM_TAKT_TOGGLE_AUTO => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &*ptr;
                let mut updated = (*st.shared.cfg_snapshot()).clone();
                updated.layout.auto_switch = !updated.layout.auto_switch;
                let now_on = updated.layout.auto_switch;
                let pos = updated.layout.toast_position.clone();
                let _ = updated.save_default();
                if let Ok(mut cfg) = st.shared.cfg.write() {
                    *cfg = Arc::new(updated);
                }
                update_tray_state(st, hwnd);
                show_toast_at(
                    if now_on {
                        "Автопереключение: ВКЛ"
                    } else {
                        "Автопереключение: ПАУЗА"
                    },
                    !now_on,
                    &pos,
                );
            }
            return LRESULT(0);
        }
        WM_TAKT_RELOAD => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let fresh = TaktConfig::load_or_create_default();
                let pos = fresh.layout.toast_position.clone();
                sound::set_enabled(fresh.layout.sound_enabled);
                sound::configure_custom_paths(
                    &fresh.layout.sound_switch_path,
                    &fresh.layout.sound_action_path,
                );
                if let Ok(mut cfg) = st.shared.cfg.write() {
                    *cfg = Arc::new(fresh);
                }
                if let Ok(mut exc) = st.shared.exceptions.lock() {
                    *exc = ExceptionStore::load_default();
                }
                reattach_touchpad(hwnd, st, "reload");
                update_tray_state(st, hwnd);
                show_toast_at("Конфиг Takt перезагружен", false, &pos);
            }
            return LRESULT(0);
        }
        WM_TAKT_LOOKUP_READY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &*ptr;
                let cfg = st.shared.cfg_snapshot();
                let cur_gen = LOOKUP_GEN.load(Ordering::SeqCst);
                loop {
                    let next = LOOKUP_QUEUE.lock().ok().and_then(|mut q| q.pop_front());
                    let Some(item) = next else { break };
                    match item {
                        LookupMsg::Show { gen, card, x, y } if gen == cur_gen => {
                            lookup_card::show_lookup_card(
                                gen,
                                card,
                                x,
                                y,
                                cfg.layout.toast_position.clone(),
                            );
                        }
                        LookupMsg::Update { gen, card } if gen == cur_gen => {
                            lookup_card::update_lookup_card(gen, card);
                        }
                        LookupMsg::Empty { gen, token } if gen == cur_gen => {
                            if cfg.layout.toast_enabled {
                                let msg = match token {
                                    Some(t) => {
                                        let short: String = t.chars().take(24).collect();
                                        format!("Look Up: «{short}» — нет перевода")
                                    }
                                    None => "Look Up: нет текста под курсором".to_string(),
                                };
                                show_toast_at(&msg, true, &cfg.layout.toast_position);
                            }
                        }
                        _ => {}
                    }
                }
            }
            return LRESULT(0);
        }
        WM_TAKT_TOAST => {
            loop {
                let next = TOAST_QUEUE.lock().ok().and_then(|mut q| q.pop_front());
                let Some((text, is_warning, pos)) = next else { break };
                show_toast_at(&text, is_warning, &pos);
            }
            return LRESULT(0);
        }
        WM_TAKT_QUIT => {
            log_line("WM_TAKT_QUIT");
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_INPUT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let cfg = st.shared.cfg_snapshot();
                if cfg.touchpad.enabled {
                    let (events, attach_msg) = st.touchpad.process_wm_input(lparam, &cfg.touchpad);
                    if let Some(m) = attach_msg {
                        log_line(&m);
                    }
                    for ev in events {
                        match ev {
                            GestureUpdate::Start {
                                axis: GestureAxis::Horizontal,
                                offset_screens,
                                ..
                            } => {
                                if swipe_stage::is_expose_open() {
                                    log_line("touchpad: horiz start skipped (expose open)");
                                    continue;
                                }
                                let live = enumerate_switchable_apps(cfg.touchpad.include_minimized);
                                if live.len() < 2 {
                                    log_line(&format!(
                                        "touchpad: horiz start skipped (switchable apps={})",
                                        live.len()
                                    ));
                                }
                                let fg = GetForegroundWindow().0 as isize;
                                if let Some((apps, active_idx)) = st.app_strip.snapshot(&live, fg) {
                                    focus_dimmer::hide();
                                    let _ = swipe_stage::begin_or_grab(
                                        apps,
                                        active_idx,
                                        offset_screens,
                                        cfg.touchpad.wrap_around,
                                        cfg.touchpad.natural_direction,
                                    );
                                }
                            }
                            GestureUpdate::Move {
                                axis: GestureAxis::Horizontal,
                                offset_screens,
                                ..
                            } => {
                                swipe_stage::update_drag(offset_screens);
                            }
                            GestureUpdate::End {
                                axis: GestureAxis::Horizontal,
                                offset_screens,
                                velocity,
                            } => {
                                if let Some((target_idx, apps)) =
                                    swipe_stage::end_drag(offset_screens, velocity)
                                {
                                    if cfg.touchpad.show_hud {
                                        strip_hud::show_strip_hud(
                                            &apps,
                                            target_idx,
                                            cfg.touchpad.hud_duration_ms,
                                        );
                                    }
                                    if cfg.touchpad.swipe_sound {
                                        sound::play(SoundCue::Action);
                                    }
                                }
                            }
                            GestureUpdate::Start {
                                axis: GestureAxis::VerticalUp,
                                offset_screens,
                                ..
                            } => {
                                focus_dimmer::hide();
                                let live = enumerate_switchable_apps(cfg.touchpad.include_minimized);
                                let z_order: Vec<isize> = live.iter().map(|a| a.hwnd).collect();
                                let fg = GetForegroundWindow().0 as isize;
                                if swipe_stage::expose_mode() == Some(ExposeMode::AppExpose) {
                                    if let Some((apps, active_idx)) = st.app_strip.snapshot(&live, fg) {
                                        swipe_stage::promote_to_mission_control(
                                            apps,
                                            active_idx,
                                            &z_order,
                                        );
                                    }
                                } else if !swipe_stage::is_expose_open() {
                                    if let Some((apps, active_idx)) = st.app_strip.snapshot(&live, fg) {
                                        swipe_stage::begin_expose_drag(
                                            ExposeMode::MissionControl,
                                            apps,
                                            active_idx,
                                            offset_screens,
                                            &z_order,
                                        );
                                    } else {
                                        log_line(&format!(
                                            "touchpad: vert_up start skipped (live={})",
                                            live.len()
                                        ));
                                    }
                                }
                            }
                            GestureUpdate::Start {
                                axis: GestureAxis::VerticalDown,
                                offset_screens,
                                ..
                            } => {
                                focus_dimmer::hide();
                                if swipe_stage::is_expose_open() {
                                    swipe_stage::begin_expose_collapse_drag(offset_screens);
                                } else {
                                    let live = enumerate_switchable_apps(cfg.touchpad.include_minimized);
                                    let fg = GetForegroundWindow().0 as isize;
                                    let fg_exe = live
                                        .iter()
                                        .find(|a| a.hwnd == fg)
                                        .map(|a| a.exe_name.clone());
                                    if let Some(exe) = fg_exe {
                                        let filtered: Vec<_> = live
                                            .into_iter()
                                            .filter(|a| a.exe_name.eq_ignore_ascii_case(&exe))
                                            .collect();
                                        let z_order: Vec<isize> =
                                            filtered.iter().map(|a| a.hwnd).collect();
                                        let apps = takt_win::build_strip_labels(&filtered, fg);
                                        if !apps.is_empty() {
                                            let active_idx = apps
                                                .iter()
                                                .position(|a| a.active)
                                                .unwrap_or(0);
                                            swipe_stage::begin_expose_drag(
                                                ExposeMode::AppExpose,
                                                apps,
                                                active_idx,
                                                offset_screens,
                                                &z_order,
                                            );
                                        }
                                    } else {
                                        log_line(&format!(
                                            "touchpad: vert_down start skipped (fg_exe not found in live={})",
                                            live.len()
                                        ));
                                    }
                                }
                            }
                            GestureUpdate::Move {
                                axis: GestureAxis::VerticalUp | GestureAxis::VerticalDown,
                                offset_screens,
                                ..
                            } => {
                                swipe_stage::update_expose_drag(offset_screens);
                            }
                            GestureUpdate::End {
                                axis: GestureAxis::VerticalUp | GestureAxis::VerticalDown,
                                offset_screens,
                                velocity,
                            } => {
                                swipe_stage::end_expose_drag(offset_screens, velocity);
                            }
                            GestureUpdate::ThreeFingerTap => {
                                if !swipe_stage::is_stage_visible() {
                                    lookup_card::close();
                                    spawn_lookup(st.shared.host_hwnd);
                                }
                            }
                            GestureUpdate::PinchZoom { steps } => {
                                if !swipe_stage::is_stage_visible()
                                    && is_telegram_media_viewer_foreground()
                                {
                                    send_ctrl_wheel(steps);
                                }
                            }
                            GestureUpdate::Cancel => {
                                swipe_stage::cancel();
                            }
                        }
                    }
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_TAKT_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP || ev == WM_CONTEXTMENU {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
                if !ptr.is_null() {
                    let st = &*ptr;
                    let cfg = st.shared.cfg_snapshot();
                    tray_menu::toggle_tray_menu(
                        hwnd,
                        cfg.layout.auto_switch,
                        cfg.layout.sound_enabled,
                        cfg.touchpad.enabled,
                        cfg.focus_dimmer.enabled,
                    );
                }
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
            match cmd {
                CMD_TOGGLE_AUTO => {
                    let _ = host_wnd_proc(hwnd, WM_TAKT_TOGGLE_AUTO, WPARAM(0), LPARAM(0));
                }
                CMD_TOGGLE_SOUND => {
                    if !ptr.is_null() {
                        let st = &*ptr;
                        let mut updated = (*st.shared.cfg_snapshot()).clone();
                        updated.layout.sound_enabled = !updated.layout.sound_enabled;
                        sound::set_enabled(updated.layout.sound_enabled);
                        let _ = updated.save_default();
                        if let Ok(mut cfg) = st.shared.cfg.write() {
                            *cfg = Arc::new(updated);
                        }
                    }
                }
                CMD_TOGGLE_TOUCHPAD => {
                    if !ptr.is_null() {
                        let st = &*ptr;
                        let mut updated = (*st.shared.cfg_snapshot()).clone();
                        updated.touchpad.enabled = !updated.touchpad.enabled;
                        let now_on = updated.touchpad.enabled;
                        let pos = updated.layout.toast_position.clone();
                        let _ = updated.save_default();
                        if let Ok(mut cfg) = st.shared.cfg.write() {
                            *cfg = Arc::new(updated);
                        }
                        show_toast_at(
                            if now_on {
                                "Свайп 3 пальцами: ВКЛ"
                            } else {
                                "Свайп 3 пальцами: ВЫКЛ"
                            },
                            !now_on,
                            &pos,
                        );
                    }
                }
                CMD_TOGGLE_DIMMER => {
                    if !ptr.is_null() {
                        toggle_focus_dimmer(&*ptr);
                    }
                }
                CMD_OPEN_TOTE => {
                    if !ptr.is_null() {
                        let st = &*ptr;
                        let cfg = st.shared.cfg_snapshot();
                        focus_dimmer::hide();
                        tote::open_or_toggle(
                            &cfg.guards.tote_dirs,
                            &cfg.files.win_e_target,
                            &cfg.layout.toast_position,
                        );
                    }
                }
                CMD_EXCEPTIONS => {
                    let p = exceptions_path();
                    if !p.exists() {
                        let _ = std::fs::create_dir_all(p.parent().unwrap_or(p.as_path()));
                        let _ = std::fs::write(&p, "# One word per line to skip auto-switching\n");
                    }
                    shell_open(&p.to_string_lossy());
                }
                CMD_CONFIG => shell_open(&config_path().to_string_lossy()),
                CMD_RELOAD => {
                    let _ = host_wnd_proc(hwnd, WM_TAKT_RELOAD, WPARAM(0), LPARAM(0));
                }
                CMD_QUIT => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, HOT_CORNER_TIMER_ID);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn create_host_and_start(cfg: TaktConfig) -> Result<HWND, String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: HOST_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            Default::default(),
            HOST_CLASS,
            w!("Takt"),
            WS_OVERLAPPEDWINDOW,
            0, 0, 0, 0,
            None, None, hinst, None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        let tb_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED_MSG.store(tb_msg, Ordering::SeqCst);
        let shell_msg = RegisterWindowMessageW(w!("SHELLHOOK"));
        SHELL_HOOK_MSG.store(shell_msg, Ordering::SeqCst);
        let shell_ok = RegisterShellHookWindow(hwnd).as_bool();
        log_line(&format!("RegisterShellHookWindow: {shell_ok} (msg=0x{shell_msg:04X})"));
        for m in [WM_TAKT_TRAY, WM_TAKT_TOGGLE_AUTO, WM_TAKT_RELOAD, WM_TAKT_QUIT, tb_msg, shell_msg] {
            if m != 0 {
                let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
            }
        }

        let icon_active = create_takt_icon(false); // Electric Sky/Indigo swap arrows ⇄
        let icon_paused = create_takt_icon(true); // Warm Amber pause bars ❚❚
        let auto_on = cfg.layout.auto_switch;
        let show_icon = if auto_on { icon_active } else { icon_paused };
        SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(show_icon.0 as isize));
        SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(show_icon.0 as isize));

        let shared = Arc::new(HookShared {
            host_hwnd: hwnd.0 as isize,
            cfg: RwLock::new(Arc::new(cfg)),
            exceptions: Mutex::new(ExceptionStore::load_default()),
            buffer: Mutex::new(TypedWordBuffer::new()),
            queue: Mutex::new(VecDeque::new()),
        });

        let state = Box::new(HostState {
            shared: Arc::clone(&shared),
            icon_active,
            icon_paused,
            hot_corner: HotCornerState::default(),
            top_right_corner: TopRightHotCornerState::default(),
            idle_ticks: 0,
            last_fg_hwnd: 0,
            last_fg_exe: String::new(),
            app_layouts: HashMap::new(),
            touchpad: TouchpadEngine::default(),
            app_strip: SpatialAppStrip::default(),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        let ptp_ok = register_touchpad_raw_input(hwnd);
        log_line(&format!("RegisterRawInputDevices(PTP): {ptp_ok}"));
        swipe_stage::warmup();

        let ok = register_tray_icon(hwnd, show_icon, auto_on);
        log_line(&format!("Shell_NotifyIconW(NIM_ADD): {ok}"));

        hooks::install_hooks(shared)?;
        log_line("WH_KEYBOARD_LL + WH_MOUSE_LL installed");

        let _ = SetTimer(hwnd, HOT_CORNER_TIMER_ID, 90, None);
        trim_working_set();
        Ok(hwnd)
    }
}

pub fn cleanup(hwnd: HWND) {
    hooks::uninstall_hooks();
    focus_dimmer::destroy();
    lookup_card::destroy();
    tote::destroy();
    swipe_stage::destroy_swipe_stage();
    strip_hud::destroy_strip_hud();
    unsafe {
        let _ = DeregisterShellHookWindow(hwnd);
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let st = Box::from_raw(ptr);
            if !st.icon_active.0.is_null() {
                let _ = DestroyIcon(st.icon_active);
            }
            if !st.icon_paused.0.is_null() {
                let _ = DestroyIcon(st.icon_paused);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takt_icons_have_transparent_corners_and_distinct_states() {
        let active = render_takt_icon_bgra(false);
        let paused = render_takt_icon_bgra(true);
        assert_eq!(active.len(), (ICON_SIZE * ICON_SIZE) as usize);
        assert_eq!(paused.len(), (ICON_SIZE * ICON_SIZE) as usize);
        assert_eq!(active[0] >> 24, 0);
        assert_eq!(paused[0] >> 24, 0);
        assert_ne!(active, paused);
    }
}

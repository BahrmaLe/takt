use crate::log::log_line;
use crate::tray::{
    CMD_CONFIG, CMD_EXCEPTIONS, CMD_OPEN_TOTE, CMD_QUIT, CMD_RELOAD, CMD_TOGGLE_AUTO,
    CMD_TOGGLE_DIMMER, CMD_TOGGLE_SOUND, CMD_TOGGLE_TOUCHPAD,
};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
    GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowThreadProcessId,
    LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW,
    WA_INACTIVE, WM_ACTIVATE, WM_COMMAND, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_PAINT, WM_SYSKEYDOWN, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

fn raise_focus_reliably(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let my_tid = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != my_tid {
            let _ = AttachThreadInput(my_tid, fg_tid, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        } else {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
        }
    }
}

const MENU_CLASS: PCWSTR = w!("TaktTrayMenuClass");
static ACTIVE_MENU_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone)]
enum Entry {
    Item {
        cmd: usize,
        label: &'static str,
        hint: &'static str,
        danger: bool,
    },
    Divider,
}

struct MenuState {
    host_hwnd: HWND,
    entries: Vec<Entry>,
    auto_on: bool,
    scale: f32,
    win_w: i32,
    win_h: i32,
    factory: ID2D1Factory,
    title_fmt: IDWriteTextFormat,
    tag_fmt: IDWriteTextFormat,
    item_fmt: IDWriteTextFormat,
    key_fmt: IDWriteTextFormat,
    rt: Option<ID2D1HwndRenderTarget>,
    selected: Option<usize>,
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn build_entries(auto_on: bool, sound_on: bool, touchpad_on: bool, dimmer_on: bool) -> Vec<Entry> {
    vec![
        Entry::Item {
            cmd: CMD_TOGGLE_AUTO,
            label: "Auto-Switch Layout",
            hint: if auto_on { "ON" } else { "OFF" },
            danger: false,
        },
        Entry::Item {
            cmd: CMD_TOGGLE_SOUND,
            label: "Tactile Audio Cues",
            hint: if sound_on { "ON" } else { "OFF" },
            danger: false,
        },
        Entry::Item {
            cmd: CMD_TOGGLE_TOUCHPAD,
            label: "3-Finger App Swipe",
            hint: if touchpad_on { "ON" } else { "OFF" },
            danger: false,
        },
        Entry::Item {
            cmd: CMD_TOGGLE_DIMMER,
            label: "OLED Focus Dimmer",
            hint: if dimmer_on { "ON" } else { "OFF" },
            danger: false,
        },
        Entry::Item {
            cmd: CMD_OPEN_TOTE,
            label: "Open Tote (Recent Files)",
            hint: "A+S+T",
            danger: false,
        },
        Entry::Divider,
        Entry::Item {
            cmd: CMD_EXCEPTIONS,
            label: "Edit exceptions.txt",
            hint: "",
            danger: false,
        },
        Entry::Item {
            cmd: CMD_CONFIG,
            label: "Edit config.toml",
            hint: "",
            danger: false,
        },
        Entry::Item {
            cmd: CMD_RELOAD,
            label: "Reload Config",
            hint: "",
            danger: false,
        },
        Entry::Divider,
        Entry::Item {
            cmd: CMD_QUIT,
            label: "Quit Takt",
            hint: "",
            danger: true,
        },
    ]
}

fn layout_height(entries: &[Entry], scale: f32) -> i32 {
    let mut h = (38.0 + 16.0) * scale;
    for e in entries {
        h += match e {
            Entry::Item { .. } => 32.0 * scale,
            Entry::Divider => 9.0 * scale,
        };
    }
    h.ceil() as i32
}

impl MenuState {
    fn row_y_range(&self, target_idx: usize) -> Option<(f32, f32)> {
        let mut y = (38.0 + 8.0) * self.scale;
        for (i, e) in self.entries.iter().enumerate() {
            let h = match e {
                Entry::Item { .. } => 32.0 * self.scale,
                Entry::Divider => 9.0 * self.scale,
            };
            if i == target_idx {
                return Some((y, y + h));
            }
            y += h;
        }
        None
    }

    fn hit_test(&self, py: i32) -> Option<usize> {
        let py_f = py as f32;
        let mut y = (38.0 + 8.0) * self.scale;
        for (i, e) in self.entries.iter().enumerate() {
            let h = match e {
                Entry::Item { .. } => 32.0 * self.scale,
                Entry::Divider => 9.0 * self.scale,
            };
            if matches!(e, Entry::Item { .. }) && py_f >= y && py_f < y + h {
                return Some(i);
            }
            y += h;
        }
        None
    }

    fn move_sel(&mut self, dir: i32) {
        let idxs: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| matches!(e, Entry::Item { .. }).then_some(i))
            .collect();
        if idxs.is_empty() {
            return;
        }
        let next = match self.selected.and_then(|s| idxs.iter().position(|&i| i == s)) {
            Some(pos) => ((pos as i32 + dir).rem_euclid(idxs.len() as i32)) as usize,
            None => if dir >= 0 { 0 } else { idxs.len() - 1 },
        };
        self.selected = Some(idxs[next]);
    }

    fn trigger(&self, hwnd: HWND, idx: usize) {
        if let Some(Entry::Item { cmd, .. }) = self.entries.get(idx) {
            let host = self.host_hwnd;
            let cv = *cmd;
            unsafe {
                let _ = DestroyWindow(hwnd);
                let _ = PostMessageW(host, WM_COMMAND, WPARAM(cv), LPARAM(0));
            }
        }
    }

    fn render(&mut self, hwnd: HWND) {
        if self.rt.is_none() {
            let pf = D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            };
            let rp = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: pf,
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: self.win_w as u32,
                    height: self.win_h as u32,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            self.rt = unsafe { self.factory.CreateHwndRenderTarget(&rp, &hp).ok() };
        }
        let Some(rt) = self.rt.as_ref() else { return };
        let s = self.scale;
        let w = self.win_w as f32;
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(24, 27, 33, 1.0)));

            let accent_col = if self.auto_on {
                color(122, 162, 247, 1.0)
            } else {
                color(224, 168, 84, 1.0)
            };
            let accent = rt.CreateSolidColorBrush(&accent_col, None).ok();
            let halo = rt
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        a: 0.20,
                        ..accent_col
                    },
                    None,
                )
                .ok();
            let hov_bg = rt.CreateSolidColorBrush(&color(39, 44, 54, 1.0), None).ok();
            let dng_bg = rt.CreateSolidColorBrush(&color(229, 128, 128, 0.14), None).ok();
            let dng_fg = rt.CreateSolidColorBrush(&color(229, 128, 128, 1.0), None).ok();
            let div = rt.CreateSolidColorBrush(&color(255, 255, 255, 0.06), None).ok();
            let tm = rt.CreateSolidColorBrush(&color(213, 219, 229, 1.0), None).ok();
            let tmut = rt.CreateSolidColorBrush(&color(144, 153, 171, 1.0), None).ok();

            if let (Some(ab), Some(hb), Some(hov_b), Some(dbg_b), Some(dfg_b), Some(div_b), Some(tm_b), Some(tmut_b)) = (
                accent.as_ref(), halo.as_ref(), hov_bg.as_ref(), dng_bg.as_ref(),
                dng_fg.as_ref(), div.as_ref(), tm.as_ref(), tmut.as_ref(),
            ) {
                rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: 19.0 * s, y: 19.0 * s }, radiusX: 6.5 * s, radiusY: 6.5 * s }, hb);
                rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: 19.0 * s, y: 19.0 * s }, radiusX: 3.3 * s, radiusY: 3.3 * s }, ab);
                let ht: Vec<u16> = "Takt".encode_utf16().collect();
                rt.DrawText(&ht, &self.title_fmt, &D2D_RECT_F { left: 32.0 * s, top: 0.0, right: w * 0.55, bottom: 38.0 * s }, tm_b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                let tg: Vec<u16> = "v1.0 \u{00B7} Local".encode_utf16().collect();
                rt.DrawText(&tg, &self.tag_fmt, &D2D_RECT_F { left: w * 0.45, top: 0.0, right: w - 14.0 * s, bottom: 38.0 * s }, tmut_b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                rt.FillRectangle(&D2D_RECT_F { left: 12.0 * s, top: 38.0 * s, right: w - 12.0 * s, bottom: 38.0 * s + 1.0 }, div_b);

                let pad_x = 8.0 * s;
                for (i, e) in self.entries.iter().enumerate() {
                    if let Some((ry0, ry1)) = self.row_y_range(i) {
                        match e {
                            Entry::Divider => {
                                let ly = (ry0 + ry1) * 0.5;
                                rt.FillRectangle(&D2D_RECT_F { left: 14.0 * s, top: ly, right: w - 14.0 * s, bottom: ly + 1.0 }, div_b);
                            }
                            Entry::Item { label, hint, danger, .. } => {
                                let sel = self.selected == Some(i);
                                if sel {
                                    let rr = D2D1_ROUNDED_RECT {
                                        rect: D2D_RECT_F { left: pad_x, top: ry0 + 1.0 * s, right: w - pad_x, bottom: ry1 - 1.0 * s },
                                        radiusX: 8.0 * s,
                                        radiusY: 8.0 * s,
                                    };
                                    rt.FillRoundedRectangle(&rr, if *danger { dbg_b } else { hov_b });
                                    let ind = D2D1_ROUNDED_RECT {
                                        rect: D2D_RECT_F { left: pad_x + 3.0 * s, top: ry0 + 8.0 * s, right: pad_x + 5.5 * s, bottom: ry1 - 8.0 * s },
                                        radiusX: 1.5 * s,
                                        radiusY: 1.5 * s,
                                    };
                                    rt.FillRoundedRectangle(&ind, if *danger { dfg_b } else { ab });
                                }
                                let wl: Vec<u16> = label.encode_utf16().collect();
                                rt.DrawText(&wl, &self.item_fmt, &D2D_RECT_F { left: pad_x + 12.0 * s, top: ry0, right: w - 58.0 * s, bottom: ry1 }, if *danger && sel { dfg_b } else { tm_b }, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                                if !hint.is_empty() {
                                    let wh: Vec<u16> = hint.encode_utf16().collect();
                                    let hb_col = if *hint == "ON" { ab } else { tmut_b };
                                    rt.DrawText(&wh, &self.key_fmt, &D2D_RECT_F { left: w - 62.0 * s, top: ry0, right: w - 16.0 * s, bottom: ry1 }, hb_col, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                                }
                            }
                        }
                    }
                }
            }
            let _ = rt.EndDraw(None, None);
        }
    }
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MenuState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_PAINT => {
                st.render(hwnd);
                let _ = ValidateRect(hwnd, None);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let hov = st.hit_test(y);
                if hov != st.selected {
                    st.selected = hov;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(i) = st.hit_test(y) {
                    st.trigger(hwnd, i);
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            WM_SYSKEYDOWN => {
                if (wparam.0 as u16) == VK_ESCAPE.0 {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    let _ = DestroyWindow(hwnd);
                } else if vk == VK_DOWN.0 {
                    st.move_sel(1);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == VK_UP.0 {
                    st.move_sel(-1);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if vk == VK_RETURN.0 {
                    if let Some(i) = st.selected {
                        st.trigger(hwnd, i);
                    }
                }
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                ACTIVE_MENU_HWND.store(0, Ordering::SeqCst);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                takt_win::trim_working_set();
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn is_open() -> bool {
    ACTIVE_MENU_HWND.load(Ordering::SeqCst) != 0
}

pub fn toggle_tray_menu(
    host_hwnd: HWND,
    auto_on: bool,
    sound_on: bool,
    touchpad_on: bool,
    dimmer_on: bool,
) {
    let _ = open_tray_menu_inner(host_hwnd, auto_on, sound_on, touchpad_on, dimmer_on, true);
}

pub(crate) fn open_tray_menu_inner(
    host_hwnd: HWND,
    auto_on: bool,
    sound_on: bool,
    touchpad_on: bool,
    dimmer_on: bool,
    show_window: bool,
) -> Option<HWND> {
    let existing = ACTIVE_MENU_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        unsafe { let _ = DestroyWindow(HWND(existing as *mut _)); }
        return None;
    }
    unsafe {
        let dpi = GetDpiForWindow(host_hwnd);
        let scale = if dpi > 0 { (dpi as f32 / 96.0).clamp(1.0, 2.0) } else { 1.25 };
        let entries = build_entries(auto_on, sound_on, touchpad_on, dimmer_on);
        let win_w = (264.0 * scale).round() as i32;
        let win_h = layout_height(&entries, scale);

        let Ok(factory) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else { return None };
        let Ok(dwrite) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else { return None };
        let Ok(title_fmt) = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 13.5 * scale, w!("en-US")) else { return None };
        let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let Ok(tag_fmt) = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 10.5 * scale, w!("en-US")) else { return None };
        let _ = tag_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        let _ = tag_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let Ok(item_fmt) = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 12.2 * scale, w!("en-US")) else { return None };
        let _ = item_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = item_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let Ok(key_fmt) = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 10.0 * scale, w!("en-US")) else { return None };
        let _ = key_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        let _ = key_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let Ok(hinst) = GetModuleHandleW(None) else { return None };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menu_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: MENU_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let sw = GetSystemMetrics(SM_CXSCREEN).max(win_w + 24);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(win_h + 90);
        let pad = (12.0 * scale).round() as i32;
        let x = pt.x.clamp(pad, (sw - win_w - pad).max(pad));
        let y = (pt.y - win_h - 14).clamp(pad, (sh - win_h - (68.0 * scale).round() as i32).max(pad));

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            MENU_CLASS,
            w!("Takt Menu"),
            WS_POPUP,
            x, y, win_w, win_h,
            None, None, hinst, None,
        ) else {
            log_line("tray_menu CreateWindowExW FAILED");
            return None;
        };

        let dark = 1i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let round = DWMWCP_ROUND.0 as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let rim_bgr: u32 = 0x00362C27;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &rim_bgr as *const _ as *const _, 4);

        let state = Box::new(MenuState {
            host_hwnd, entries, auto_on, scale, win_w, win_h, factory, title_fmt, tag_fmt, item_fmt, key_fmt,
            rt: None, selected: None,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        ACTIVE_MENU_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        if show_window {
            let _ = ShowWindow(hwnd, SW_SHOW);
            raise_focus_reliably(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            let _ = UpdateWindow(hwnd);
        }
        Some(hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW};

    static UI_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn tray_menu_esc_and_deactivate_destroy_window() {
        let _g = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let h1 = open_tray_menu_inner(HWND(std::ptr::null_mut()), true, true, true, true, false).expect("menu 1");
        unsafe {
            let _ = SendMessageW(h1, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            assert!(!IsWindow(h1).as_bool());
        }
        assert_eq!(ACTIVE_MENU_HWND.load(Ordering::SeqCst), 0);

        let h2 = open_tray_menu_inner(HWND(std::ptr::null_mut()), false, true, true, false, false).expect("menu 2");
        unsafe {
            let _ = SendMessageW(h2, WM_ACTIVATE, WPARAM(WA_INACTIVE as usize), LPARAM(0));
            assert!(!IsWindow(h2).as_bool());
        }
        assert_eq!(ACTIVE_MENU_HWND.load(Ordering::SeqCst), 0);

        let h3 = open_tray_menu_inner(HWND(std::ptr::null_mut()), true, false, false, true, false).expect("menu 3");
        unsafe {
            let _ = SendMessageW(h3, WM_SYSKEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            assert!(!IsWindow(h3).as_bool());
        }
        assert_eq!(ACTIVE_MENU_HWND.load(Ordering::SeqCst), 0);
    }
}

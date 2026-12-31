//! Sleek non-activating Direct2D spatial strip HUD shown briefly on 3-finger app swipe.

use std::sync::atomic::{AtomicIsize, Ordering};
use takt_win::StripApp;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetDC, GetDeviceCaps, InvalidateRect, ReleaseDC, UpdateWindow, ValidateRect, LOGPIXELSX,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    KillTimer, RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, SM_CXSCREEN, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE,
    WM_DESTROY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const HUD_CLASS: PCWSTR = w!("TaktStripHudClass");
const HIDE_TIMER_ID: usize = 41;
const MAX_VISIBLE: usize = 5;

static ACTIVE_HUD_HWND: AtomicIsize = AtomicIsize::new(0);

struct HudState {
    apps: Vec<StripApp>,
    active_index: usize,
    scale: f32,
    win_w: i32,
    win_h: i32,
    factory: ID2D1Factory,
    fmt_active: IDWriteTextFormat,
    fmt_idle: IDWriteTextFormat,
    rt: Option<ID2D1HwndRenderTarget>,
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn visible_window(total: usize, active: usize) -> (usize, usize) {
    if total <= MAX_VISIBLE {
        return (0, total);
    }
    let half = MAX_VISIBLE / 2;
    let start = active.saturating_sub(half).min(total - MAX_VISIBLE);
    (start, start + MAX_VISIBLE)
}

fn compute_hud_width(vis_count: usize, has_left: bool, has_right: bool, scale: f32) -> i32 {
    let slot_w = 128.0;
    let gap = 6.0;
    let pad_x = 12.0;
    let arrow_w = (if has_left { 20.0 } else { 0.0 }) + (if has_right { 20.0 } else { 0.0 });
    let inner = vis_count as f32 * slot_w + vis_count.saturating_sub(1) as f32 * gap;
    ((pad_x * 2.0 + arrow_w + inner) * scale).round() as i32
}

impl HudState {
    fn ensure_rt(&mut self, hwnd: HWND) {
        if let Some(rt) = self.rt.as_ref() {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U {
                    width: self.win_w.max(1) as u32,
                    height: self.win_h.max(1) as u32,
                });
            }
            return;
        }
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
                width: self.win_w.max(1) as u32,
                height: self.win_h.max(1) as u32,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };
        self.rt = unsafe { self.factory.CreateHwndRenderTarget(&rp, &hp).ok() };
    }

    fn render(&mut self, hwnd: HWND) {
        self.ensure_rt(hwnd);
        let Some(rt) = self.rt.as_ref() else { return };
        let s = self.scale;
        let h = self.win_h as f32;
        let (start, end) = visible_window(self.apps.len(), self.active_index);
        let has_left = start > 0;
        let has_right = end < self.apps.len();

        unsafe {
            rt.BeginDraw();
            // Deep smoked obsidian matching Takt & Smooth capsules
            rt.Clear(Some(&color(24, 27, 33, 1.0)));

            let pill_bg = rt.CreateSolidColorBrush(&color(43, 52, 68, 1.0), None).ok();
            let pill_rim = rt.CreateSolidColorBrush(&color(96, 165, 250, 0.55), None).ok();
            let sky = rt.CreateSolidColorBrush(&color(96, 165, 250, 1.0), None).ok();
            let txt_on = rt.CreateSolidColorBrush(&color(226, 232, 240, 1.0), None).ok();
            let txt_off = rt.CreateSolidColorBrush(&color(144, 153, 171, 1.0), None).ok();

            if let (Some(pb), Some(pr), Some(sb), Some(on_b), Some(off_b)) = (
                pill_bg.as_ref(),
                pill_rim.as_ref(),
                sky.as_ref(),
                txt_on.as_ref(),
                txt_off.as_ref(),
            ) {
                let mut x = 12.0 * s;
                if has_left {
                    let ar: Vec<u16> = "\u{25C0}".encode_utf16().collect();
                    let r = D2D_RECT_F { left: x, top: 0.0, right: x + 16.0 * s, bottom: h };
                    rt.DrawText(&ar, &self.fmt_idle, &r, off_b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                    x += 20.0 * s;
                }

                let slot_w = 128.0 * s;
                let gap = 6.0 * s;
                let pad_y = 6.0 * s;

                for idx in start..end {
                    let app = &self.apps[idx];
                    let is_act = idx == self.active_index;
                    let rect = D2D_RECT_F {
                        left: x,
                        top: pad_y,
                        right: x + slot_w,
                        bottom: h - pad_y,
                    };
                    if is_act {
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 10.0 * s,
                            radiusY: 10.0 * s,
                        };
                        rt.FillRoundedRectangle(&rr, pb);
                        rt.DrawRoundedRectangle(&rr, pr, 1.0, None);
                        rt.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: D2D_POINT_2F { x: x + 12.0 * s, y: h * 0.5 },
                                radiusX: 3.0 * s,
                                radiusY: 3.0 * s,
                            },
                            sb,
                        );
                    }
                    let txt_rect = D2D_RECT_F {
                        left: if is_act { x + 20.0 * s } else { x + 6.0 * s },
                        top: 0.0,
                        right: x + slot_w - 6.0 * s,
                        bottom: h,
                    };
                    let wl: Vec<u16> = app.label.encode_utf16().collect();
                    rt.DrawText(
                        &wl,
                        if is_act { &self.fmt_active } else { &self.fmt_idle },
                        &txt_rect,
                        if is_act { on_b } else { off_b },
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                    x += slot_w + gap;
                }

                if has_right {
                    let ar: Vec<u16> = "\u{25B6}".encode_utf16().collect();
                    let r = D2D_RECT_F { left: x - gap + 4.0 * s, top: 0.0, right: x - gap + 20.0 * s, bottom: h };
                    rt.DrawText(&ar, &self.fmt_idle, &r, off_b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                }
            }

            let _ = rt.EndDraw(None, None);
        }
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_PAINT => {
                st.render(hwnd);
                let _ = ValidateRect(hwnd, None);
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == HIDE_TIMER_ID => {
                let _ = KillTimer(hwnd, HIDE_TIMER_ID);
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, HIDE_TIMER_ID);
                ACTIVE_HUD_HWND.store(0, Ordering::SeqCst);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn apply_ellipsis(dwrite: &IDWriteFactory, fmt: &IDWriteTextFormat) {
    unsafe {
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        if let Ok(sign) = dwrite.CreateEllipsisTrimmingSign(fmt) {
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trim, &sign);
        }
    }
}

pub fn show_strip_hud(apps: &[StripApp], active_index: usize, duration_ms: u32) {
    let _ = show_strip_hud_inner(apps, active_index, duration_ms, true);
}

pub(crate) fn show_strip_hud_inner(
    apps: &[StripApp],
    active_index: usize,
    duration_ms: u32,
    show_window: bool,
) -> Option<HWND> {
    if apps.is_empty() {
        return None;
    }
    let active_clamped = active_index.min(apps.len() - 1);
    let (start, end) = visible_window(apps.len(), active_clamped);
    let has_left = start > 0;
    let has_right = end < apps.len();

    unsafe {
        let existing = ACTIVE_HUD_HWND.load(Ordering::SeqCst);
        if existing != 0 {
            let hwnd = HWND(existing as *mut _);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.apps = apps.to_vec();
                st.active_index = active_clamped;
                let new_w = compute_hud_width(end - start, has_left, has_right, st.scale);
                st.win_w = new_w;
                let sw = GetSystemMetrics(SM_CXSCREEN).max(new_w + 20);
                let x = (sw - new_w) / 2;
                let y = (46.0 * st.scale).round() as i32;
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, new_w, st.win_h, SWP_NOACTIVATE);
                if show_window {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = InvalidateRect(hwnd, None, false);
                    let _ = UpdateWindow(hwnd);
                }
                let _ = SetTimer(hwnd, HIDE_TIMER_ID, duration_ms, None);
                return Some(hwnd);
            }
        }

        let hdc = GetDC(None);
        let dpi = if !hdc.0.is_null() {
            let d = GetDeviceCaps(hdc, LOGPIXELSX);
            let _ = ReleaseDC(None, hdc);
            d
        } else {
            96
        };
        let scale = if dpi > 0 { (dpi as f32 / 96.0).clamp(1.0, 2.5) } else { 1.0 };
        let win_w = compute_hud_width(end - start, has_left, has_right, scale);
        let win_h = (42.0 * scale).round() as i32;

        let Ok(factory) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else {
            return None;
        };
        let Ok(dwrite) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else {
            return None;
        };
        let Ok(fmt_active) = dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            12.0 * scale,
            w!("en-US"),
        ) else {
            return None;
        };
        let _ = fmt_active.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = fmt_active.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis(&dwrite, &fmt_active);

        let Ok(fmt_idle) = dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5 * scale,
            w!("en-US"),
        ) else {
            return None;
        };
        let _ = fmt_idle.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = fmt_idle.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis(&dwrite, &fmt_idle);

        let Ok(hinst) = GetModuleHandleW(None) else { return None };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: HUD_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let sw = GetSystemMetrics(SM_CXSCREEN).max(win_w + 20);
        let x = (sw - win_w) / 2;
        let y = (46.0 * scale).round() as i32;

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            HUD_CLASS,
            w!("Takt Strip"),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        ) else {
            return None;
        };

        let dark = 1i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let round = DWMWCP_ROUND.0 as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let rim_bgr: u32 = 0x00463A32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &rim_bgr as *const _ as *const _, 4);

        let st = Box::new(HudState {
            apps: apps.to_vec(),
            active_index: active_clamped,
            scale,
            win_w,
            win_h,
            factory,
            fmt_active,
            fmt_idle,
            rt: None,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(st) as isize);
        ACTIVE_HUD_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        if show_window {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(hwnd, None, false);
            let _ = UpdateWindow(hwnd);
        }
        let _ = SetTimer(hwnd, HIDE_TIMER_ID, duration_ms, None);
        Some(hwnd)
    }
}

pub fn destroy_strip_hud() {
    let raw = ACTIVE_HUD_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut _));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW};

    #[test]
    fn strip_hud_updates_timer_hides_and_destroys_cleanly() {
        let apps = vec![
            StripApp { hwnd: 1, label: "Edge".into(), exe_name: "msedge.exe".into(), rect: (0, 0, 1920, 1080), active: false },
            StripApp { hwnd: 2, label: "Antigravity".into(), exe_name: "Antigravity IDE.exe".into(), rect: (0, 0, 1920, 1080), active: true },
            StripApp { hwnd: 3, label: "Telegram".into(), exe_name: "Telegram.exe".into(), rect: (0, 0, 1920, 1080), active: false },
        ];
        let h = show_strip_hud_inner(&apps, 1, 500, false).expect("hud hwnd");
        let h2 = show_strip_hud_inner(&apps, 2, 500, false).expect("hud reuse");
        assert_eq!(h, h2);
        unsafe {
            let _ = SendMessageW(h, WM_TIMER, WPARAM(HIDE_TIMER_ID), LPARAM(0));
            assert!(IsWindow(h).as_bool());
        }
        destroy_strip_hud();
        unsafe {
            assert!(!IsWindow(h).as_bool());
        }
        assert_eq!(ACTIVE_HUD_HWND.load(Ordering::SeqCst), 0);
    }
}

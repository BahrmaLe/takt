//! Reusable, non-activating Direct2D card for Hybrid `Look Up` (3-finger tap or `Alt+Shift+L`).
//! - Solid dark background brush + synchronous first-frame D2D render (`BeginPaint`/`EndPaint`)
//!   with zero `WS_EX_LAYERED` redirection conflict and zero startup warmup allocation.
//! - Never steals focus (`WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE => MA_NOACTIVATE`).
//! - Lock-free `is_open()` & `contains_point()` let `WH_MOUSE_LL` / `WH_KEYBOARD_LL` dismiss
//!   instantly on any outside click, scroll, Esc, or non-modifier keypress.

use crate::log::log_line;
use crate::sound::{self, SoundCue};
use crate::toast::show_toast_at;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, Ordering};
use takt_win::{clipboard_set_text, LookupCard};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    UpdateWindow, ValidateRect, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, IsWindowVisible,
    LoadCursorW, RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_PAINT, WM_RBUTTONUP, WM_SYSKEYDOWN, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const LOOKUP_CLASS: PCWSTR = w!("TaktLookupCardClass");

static ACTIVE_LOOKUP_HWND: AtomicIsize = AtomicIsize::new(0);
static LOOKUP_VISIBLE: AtomicBool = AtomicBool::new(false);
static ACTIVE_RECT_L: AtomicI32 = AtomicI32::new(0);
static ACTIVE_RECT_T: AtomicI32 = AtomicI32::new(0);
static ACTIVE_RECT_R: AtomicI32 = AtomicI32::new(0);
static ACTIVE_RECT_B: AtomicI32 = AtomicI32::new(0);
static ACTIVE_GEN: AtomicU64 = AtomicU64::new(0);

struct LookupState {
    card: LookupCard,
    toast_pos: String,
    scale: f32,
    win_w: i32,
    win_h: i32,
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    badge_fmt: Option<IDWriteTextFormat>,
    query_fmt: Option<IDWriteTextFormat>,
    headline_fmt: Option<IDWriteTextFormat>,
    detail_fmt: Option<IDWriteTextFormat>,
    footer_fmt: Option<IDWriteTextFormat>,
    fmt_scale: f32,
    rt: Option<ID2D1HwndRenderTarget>,
    rt_size: (u32, u32),
    d2d_fail_count: u8,
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn badge_colors(badge: &str) -> (D2D1_COLOR_F, D2D1_COLOR_F, D2D1_COLOR_F) {
    if badge.starts_with("COLOR") {
        (color(167, 139, 250, 0.16), color(167, 139, 250, 0.34), color(196, 181, 253, 1.0))
    } else if badge.starts_with("FX") || badge.starts_with("CALC") {
        (color(92, 201, 161, 0.16), color(92, 201, 161, 0.34), color(126, 217, 183, 1.0))
    } else if badge.starts_with("UNIX") || badge.starts_with("DATA") || badge.starts_with("UNIT") {
        (color(224, 168, 84, 0.16), color(224, 168, 84, 0.34), color(235, 191, 120, 1.0))
    } else if badge.contains("RU") || badge.contains("EN") {
        (color(96, 165, 250, 0.16), color(96, 165, 250, 0.34), color(147, 197, 253, 1.0))
    } else {
        (color(255, 255, 255, 0.08), color(255, 255, 255, 0.16), color(186, 195, 210, 1.0))
    }
}

unsafe fn apply_ellipsis(dwrite: &IDWriteFactory, fmt: &IDWriteTextFormat) {
    let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    if let Ok(sign) = dwrite.CreateEllipsisTrimmingSign(fmt) {
        let trim = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        let _ = fmt.SetTrimming(&trim, Some(&sign));
    }
}

impl LookupState {
    fn ensure_formats(&mut self, scale: f32) {
        if self.badge_fmt.is_some() && (self.fmt_scale - scale).abs() < 0.01 {
            return;
        }
        unsafe {
            let dw = &self.dwrite;
            let badge_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    9.8 * scale,
                    w!("en-US"),
                )
                .ok();
            if let Some(ref f) = badge_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }

            let query_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    10.5 * scale,
                    w!("en-US"),
                )
                .ok();
            if let Some(ref f) = query_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                apply_ellipsis(dw, f);
            }

            let headline_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    16.5 * scale,
                    w!("en-US"),
                )
                .ok();
            if let Some(ref f) = headline_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                apply_ellipsis(dw, f);
            }

            let detail_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    11.2 * scale,
                    w!("en-US"),
                )
                .ok();
            if let Some(ref f) = detail_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            }

            let footer_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    9.8 * scale,
                    w!("en-US"),
                )
                .ok();
            if let Some(ref f) = footer_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }

            self.badge_fmt = badge_fmt;
            self.query_fmt = query_fmt;
            self.headline_fmt = headline_fmt;
            self.detail_fmt = detail_fmt;
            self.footer_fmt = footer_fmt;
            self.fmt_scale = scale;
        }
    }

    fn ensure_rt(&mut self, hwnd: HWND) -> Option<ID2D1HwndRenderTarget> {
        let want = (self.win_w.max(1) as u32, self.win_h.max(1) as u32);
        if let Some(rt) = &self.rt {
            if self.rt_size != want {
                unsafe {
                    let _ = rt.Resize(&D2D_SIZE_U {
                        width: want.0,
                        height: want.1,
                    });
                }
                self.rt_size = want;
            }
            return Some(rt.clone());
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
                width: want.0,
                height: want.1,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };
        let rt = unsafe { self.factory.CreateHwndRenderTarget(&rp, &hp).ok()? };
        self.rt = Some(rt.clone());
        self.rt_size = want;
        Some(rt)
    }

    fn render(&mut self, hwnd: HWND) {
        if self.d2d_fail_count >= 2 {
            return;
        }
        self.ensure_formats(self.scale);
        let Some(rt) = self.ensure_rt(hwnd) else {
            self.d2d_fail_count = self.d2d_fail_count.saturating_add(1);
            return;
        };
        let (
            Some(badge_fmt),
            Some(query_fmt),
            Some(headline_fmt),
            Some(detail_fmt),
            Some(footer_fmt),
        ) = (
            self.badge_fmt.as_ref(),
            self.query_fmt.as_ref(),
            self.headline_fmt.as_ref(),
            self.detail_fmt.as_ref(),
            self.footer_fmt.as_ref(),
        )
        else {
            return;
        };

        let s = self.scale;
        let w = self.win_w as f32;
        let h = self.win_h as f32;
        let pad = 16.0 * s;

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(24, 27, 33, 1.0)));

            let (bf_c, br_c, bt_c) = badge_colors(&self.card.badge);
            if let (Ok(bf), Ok(br), Ok(bt), Ok(tm), Ok(tmut), Ok(div)) = (
                rt.CreateSolidColorBrush(&bf_c, None),
                rt.CreateSolidColorBrush(&br_c, None),
                rt.CreateSolidColorBrush(&bt_c, None),
                rt.CreateSolidColorBrush(&color(222, 228, 238, 1.0), None),
                rt.CreateSolidColorBrush(&color(144, 153, 171, 1.0), None),
                rt.CreateSolidColorBrush(&color(255, 255, 255, 0.07), None),
            ) {
                // Badge pill (top-left)
                let badge_w = ((self.card.badge.chars().count() as f32 * 6.8) + 18.0).max(58.0) * s;
                let pill_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: pad,
                        top: 14.0 * s,
                        right: pad + badge_w,
                        bottom: 34.0 * s,
                    },
                    radiusX: 6.0 * s,
                    radiusY: 6.0 * s,
                };
                rt.FillRoundedRectangle(&pill_rr, &bf);
                rt.DrawRoundedRectangle(&pill_rr, &br, 1.0, None);
                let bw: Vec<u16> = self.card.badge.encode_utf16().collect();
                rt.DrawText(
                    &bw,
                    badge_fmt,
                    &pill_rr.rect,
                    &bt,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );

                // Original query (top-right muted)
                let qw: Vec<u16> = self.card.query.encode_utf16().collect();
                rt.DrawText(
                    &qw,
                    query_fmt,
                    &D2D_RECT_F {
                        left: pad + badge_w + 10.0 * s,
                        top: 14.0 * s,
                        right: w - pad,
                        bottom: 34.0 * s,
                    },
                    &tmut,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );

                // Optional color swatch + Headline
                let mut text_left = pad;
                if let Some((r, g, b)) = self.card.color_rgb {
                    if let (Ok(sw_b), Ok(sw_rim)) = (
                        rt.CreateSolidColorBrush(&color(r, g, b, 1.0), None),
                        rt.CreateSolidColorBrush(&color(255, 255, 255, 0.22), None),
                    ) {
                        let sw_rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: pad,
                                top: 46.0 * s,
                                right: pad + 28.0 * s,
                                bottom: 74.0 * s,
                            },
                            radiusX: 7.0 * s,
                            radiusY: 7.0 * s,
                        };
                        rt.FillRoundedRectangle(&sw_rr, &sw_b);
                        rt.DrawRoundedRectangle(&sw_rr, &sw_rim, 1.0, None);
                    }
                    text_left = pad + 38.0 * s;
                }

                let hw: Vec<u16> = self.card.headline.encode_utf16().collect();
                rt.DrawText(
                    &hw,
                    headline_fmt,
                    &D2D_RECT_F {
                        left: text_left,
                        top: 42.0 * s,
                        right: w - pad,
                        bottom: 76.0 * s,
                    },
                    &tm,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );

                // Detail text
                let dw: Vec<u16> = self.card.detail.encode_utf16().collect();
                rt.DrawText(
                    &dw,
                    detail_fmt,
                    &D2D_RECT_F {
                        left: pad,
                        top: 78.0 * s,
                        right: w - pad,
                        bottom: h - 30.0 * s,
                    },
                    &tmut,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );

                // Divider + quiet footer
                let fy = h - 28.0 * s;
                rt.FillRectangle(
                    &D2D_RECT_F {
                        left: pad,
                        top: fy,
                        right: w - pad,
                        bottom: fy + 1.0,
                    },
                    &div,
                );
                let footer_txt = if self.card.copy_value.is_empty() {
                    "\u{0417}\u{0430}\u{0433}\u{0440}\u{0443}\u{0437}\u{043A}\u{0430}\u{2026} \u{00B7} Esc to close"
                } else {
                    "Click to copy \u{00B7} Esc to close"
                };
                let fw: Vec<u16> = footer_txt.encode_utf16().collect();
                rt.DrawText(
                    &fw,
                    footer_fmt,
                    &D2D_RECT_F {
                        left: pad,
                        top: fy,
                        right: w - pad,
                        bottom: h,
                    },
                    &tmut,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            if let Err(e) = rt.EndDraw(None, None) {
                self.d2d_fail_count = self.d2d_fail_count.saturating_add(1);
                log_line(&format!(
                    "lookup_card: EndDraw failed (#{}): {e:?}",
                    self.d2d_fail_count
                ));
                self.rt = None;
                self.rt_size = (0, 0);
            } else {
                self.d2d_fail_count = 0;
            }
        }
    }
}

fn hide_window(hwnd: HWND) {
    LOOKUP_VISIBLE.store(false, Ordering::Release);
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe extern "system" fn lookup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LookupState;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if !ptr.is_null() && IsWindowVisible(hwnd).as_bool() {
                (*ptr).render(hwnd);
            }
            let _ = EndPaint(hwnd, &ps);
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if !ptr.is_null() {
                let copy_val = (*ptr).card.copy_value.clone();
                let pos = (*ptr).toast_pos.clone();
                if !copy_val.is_empty() {
                    let _ = clipboard_set_text(&copy_val);
                    sound::play(SoundCue::Action);
                    hide_window(hwnd);
                    show_toast_at("Скопировано", false, &pos);
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            hide_window(hwnd);
            return LRESULT(0);
        }
        WM_SYSKEYDOWN | WM_KEYDOWN => {
            if (wparam.0 as u16) == VK_ESCAPE.0 {
                hide_window(hwnd);
                return LRESULT(0);
            }
        }
        WM_DESTROY => {
            LOOKUP_VISIBLE.store(false, Ordering::Release);
            if ACTIVE_LOOKUP_HWND.load(Ordering::SeqCst) == hwnd.0 as isize {
                ACTIVE_LOOKUP_HWND.store(0, Ordering::SeqCst);
            }
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_lookup_hwnd() -> Option<HWND> {
    let existing = ACTIVE_LOOKUP_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        return Some(HWND(existing as *mut _));
    }
    unsafe {
        let factory =
            D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let dwrite = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let hinst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(lookup_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(0x00211B18)),
            lpszClassName: LOOKUP_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            LOOKUP_CLASS,
            w!("Takt Look Up"),
            WS_POPUP,
            0,
            0,
            360,
            144,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;

        let dark = 1i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            4,
        );
        let round = DWMWCP_ROUND.0 as i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            4,
        );
        let rim_bgr: u32 = 0x00362C27;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &rim_bgr as *const _ as *const _, 4);

        let placeholder = LookupCard {
            query: String::new(),
            badge: "LOOKUP".to_string(),
            headline: String::new(),
            detail: String::new(),
            copy_value: String::new(),
            color_rgb: None,
        };
        let mut st = Box::new(LookupState {
            card: placeholder,
            toast_pos: "top-center".to_string(),
            scale: 1.0,
            win_w: 360,
            win_h: 144,
            factory,
            dwrite,
            badge_fmt: None,
            query_fmt: None,
            headline_fmt: None,
            detail_fmt: None,
            footer_fmt: None,
            fmt_scale: 0.0,
            rt: None,
            rt_size: (0, 0),
            d2d_fail_count: 0,
        });
        st.ensure_formats(1.0);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(st) as isize);
        ACTIVE_LOOKUP_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = ValidateRect(hwnd, None);
        Some(hwnd)
    }
}

/// Lock-free visibility check safe to call from `WH_MOUSE_LL` / `WH_KEYBOARD_LL`.
#[inline]
pub fn is_open() -> bool {
    LOOKUP_VISIBLE.load(Ordering::Acquire)
}

/// Lock-free hit-test safe to call from `WH_MOUSE_LL`.
#[inline]
pub fn contains_point(x: i32, y: i32) -> bool {
    if !is_open() {
        return false;
    }
    x >= ACTIVE_RECT_L.load(Ordering::Relaxed)
        && x < ACTIVE_RECT_R.load(Ordering::Relaxed)
        && y >= ACTIVE_RECT_T.load(Ordering::Relaxed)
        && y < ACTIVE_RECT_B.load(Ordering::Relaxed)
}

/// Hides immediately while keeping D2D/DWrite resources warm for instant next tap.
pub fn close() {
    let raw = ACTIVE_LOOKUP_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        hide_window(HWND(raw as *mut _));
    } else {
        LOOKUP_VISIBLE.store(false, Ordering::Release);
    }
}

/// Destroys the reusable HWND on Takt shutdown.
pub fn destroy() {
    LOOKUP_VISIBLE.store(false, Ordering::Release);
    let raw = ACTIVE_LOOKUP_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut _));
        }
    }
}

pub fn show_lookup_card(
    gen: u64,
    card: LookupCard,
    anchor_x: i32,
    anchor_y: i32,
    toast_pos: String,
) {
    let _ = open_lookup_card_inner(gen, card, anchor_x, anchor_y, toast_pos, true);
}

/// Swaps the card content in place without moving, hiding, or re-fading.
pub fn update_lookup_card(gen: u64, card: LookupCard) {
    if !is_open() || ACTIVE_GEN.load(Ordering::Acquire) != gen {
        return;
    }
    let raw = ACTIVE_LOOKUP_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LookupState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        st.card = card;
        st.d2d_fail_count = 0;
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
}

pub(crate) fn open_lookup_card_inner(
    gen: u64,
    card: LookupCard,
    anchor_x: i32,
    anchor_y: i32,
    toast_pos: String,
    show_window: bool,
) -> Option<HWND> {
    let hwnd = ensure_lookup_hwnd()?;
    unsafe {
        let hmon = MonitorFromPoint(
            POINT {
                x: anchor_x,
                y: anchor_y,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x as f32 / 96.0).clamp(1.0, 2.25);

        let win_w = (360.0 * scale).round() as i32;
        let win_h = (144.0 * scale).round() as i32;
        let pad = (12.0 * scale).round() as i32;

        let wa = mi.rcWork;
        let max_x = (wa.right - win_w - pad).max(wa.left + pad);
        let x = (anchor_x - win_w / 2).clamp(wa.left + pad, max_x);
        let above_y = anchor_y - win_h - (18.0 * scale).round() as i32;
        let below_y = anchor_y + (22.0 * scale).round() as i32;
        let max_y = (wa.bottom - win_h - pad).max(wa.top + pad);
        let y = if above_y >= wa.top + pad {
            above_y
        } else {
            below_y.clamp(wa.top + pad, max_y)
        };

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LookupState;
        if ptr.is_null() {
            return None;
        }
        let st = &mut *ptr;
        st.card = card;
        st.toast_pos = toast_pos;
        st.scale = scale;
        st.win_w = win_w;
        st.win_h = win_h;
        st.d2d_fail_count = 0;

        ACTIVE_RECT_L.store(x, Ordering::Relaxed);
        ACTIVE_RECT_T.store(y, Ordering::Relaxed);
        ACTIVE_RECT_R.store(x + win_w, Ordering::Relaxed);
        ACTIVE_RECT_B.store(y + win_h, Ordering::Relaxed);
        ACTIVE_GEN.store(gen, Ordering::Release);

        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, win_w, win_h, SWP_NOACTIVATE);

        LOOKUP_VISIBLE.store(true, Ordering::Release);
        if show_window {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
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

    static LOOKUP_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn sample_card(headline: &str) -> LookupCard {
        LookupCard {
            query: "#60A5FA".to_string(),
            badge: "COLOR".to_string(),
            headline: headline.to_string(),
            detail: "RGB(96, 165, 250) \u{00B7} HSL(213\u{00B0}, 94%, 68%)".to_string(),
            copy_value: headline.to_string(),
            color_rgb: Some((0x60, 0xA5, 0xFA)),
        }
    }

    #[test]
    fn lookup_card_reuses_hwnd_hit_tests_updates_in_place_and_hides() {
        let _g = LOOKUP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy();

        let h1 = open_lookup_card_inner(1, sample_card("loading"), 500, 500, "top-center".to_string(), false)
            .expect("lookup 1");
        assert!(is_open());
        let l = ACTIVE_RECT_L.load(Ordering::Relaxed);
        let t = ACTIVE_RECT_T.load(Ordering::Relaxed);
        assert!(contains_point(l + 10, t + 10));
        assert!(!contains_point(l - 10, t - 10));

        // Stale gen update is ignored; matching gen updates in place
        update_lookup_card(999, sample_card("stale"));
        update_lookup_card(1, sample_card("translated"));
        unsafe {
            let ptr = GetWindowLongPtrW(h1, GWLP_USERDATA) as *const LookupState;
            assert_eq!((*ptr).card.headline, "translated");

            // Esc hides immediately without destroying the reusable HWND
            let _ = SendMessageW(h1, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            assert!(!is_open());
            assert!(IsWindow(h1).as_bool());
        }

        // Re-opening reuses the exact same HWND
        let h2 = open_lookup_card_inner(2, sample_card("second"), 500, 500, "top-center".to_string(), false)
            .expect("lookup 2");
        assert_eq!(h1, h2);
        assert!(is_open());

        destroy();
        assert!(!is_open());
        unsafe {
            assert!(!IsWindow(h1).as_bool());
        }
    }

    #[test]
    fn lookup_card_paint_and_message_pump_never_starves_wm_timer() {
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::GetUpdateRect;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, KillTimer, PeekMessageW, SetTimer, TranslateMessage, MSG, PM_REMOVE,
            WM_PAINT, WM_TIMER,
        };

        let _g = LOOKUP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy();

        let hwnd = open_lookup_card_inner(
            1,
            sample_card("test"),
            500,
            500,
            "top-center".to_string(),
            false,
        )
        .expect("lookup hwnd");
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
            let _ = SendMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            let mut rc = RECT::default();
            assert!(
                !GetUpdateRect(hwnd, Some(&mut rc), false).as_bool(),
                "lookup_card HWND must be clean after WM_PAINT"
            );

            let _ = SetTimer(hwnd, 992, 15, None);
            let deadline = Instant::now() + Duration::from_millis(300);
            let mut paint_count = 0usize;
            let mut timer_fired = false;
            let mut msg = MSG::default();
            while Instant::now() < deadline {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_PAINT {
                        paint_count += 1;
                    }
                    if msg.message == WM_TIMER && msg.hwnd == hwnd && msg.wParam.0 == 992 {
                        timer_fired = true;
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            let _ = KillTimer(hwnd, 992);
            destroy();
            assert!(timer_fired, "WM_TIMER was starved by lookup_card paint loop");
            assert!(
                paint_count <= 2,
                "unexpected repeated WM_PAINT while hidden: {paint_count}"
            );
        }
    }
}

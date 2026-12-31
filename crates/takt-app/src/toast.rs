use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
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
    KillTimer, RegisterClassW, SetTimer, SetWindowLongPtrW, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, WM_DESTROY, WM_ERASEBKGND,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const TOAST_CLASS: PCWSTR = w!("TaktToastClass");
const TIMER_CLOSE: usize = 42;
static ACTIVE_TOAST: AtomicIsize = AtomicIsize::new(0);

struct ToastState {
    text: String,
    accent: D2D1_COLOR_F,
    scale: f32,
    w: i32,
    h: i32,
    factory: ID2D1Factory,
    fmt: IDWriteTextFormat,
    rt: Option<ID2D1HwndRenderTarget>,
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

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                if st.d2d_fail_count < 2 {
                    if st.rt.is_none() {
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
                                width: st.w as u32,
                                height: st.h as u32,
                            },
                            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                        };
                        match st.factory.CreateHwndRenderTarget(&rp, &hp) {
                            Ok(rt) => st.rt = Some(rt),
                            Err(_) => st.d2d_fail_count = st.d2d_fail_count.saturating_add(1),
                        }
                    }
                    if let Some(rt) = st.rt.as_ref() {
                        let s = st.scale;
                        rt.BeginDraw();
                        rt.Clear(Some(&color(24, 27, 33, 1.0)));
                        if let (Ok(dot_b), Ok(txt_b)) = (
                            rt.CreateSolidColorBrush(&st.accent, None),
                            rt.CreateSolidColorBrush(&color(213, 219, 229, 1.0), None),
                        ) {
                            rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F {
                                        x: 16.0 * s,
                                        y: st.h as f32 * 0.5,
                                    },
                                    radiusX: 4.0 * s,
                                    radiusY: 4.0 * s,
                                },
                                &dot_b,
                            );
                            let wide: Vec<u16> = st.text.encode_utf16().collect();
                            rt.DrawText(
                                &wide,
                                &st.fmt,
                                &D2D_RECT_F {
                                    left: 28.0 * s,
                                    top: 0.0,
                                    right: st.w as f32 - 14.0 * s,
                                    bottom: st.h as f32,
                                },
                                &txt_b,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                        if rt.EndDraw(None, None).is_err() {
                            st.d2d_fail_count = st.d2d_fail_count.saturating_add(1);
                            st.rt = None;
                        } else {
                            st.d2d_fail_count = 0;
                        }
                    }
                }
                let _ = ValidateRect(hwnd, None);
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_CLOSE => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, TIMER_CLOSE);
                if ACTIVE_TOAST.load(Ordering::SeqCst) == hwnd.0 as isize {
                    ACTIVE_TOAST.store(0, Ordering::SeqCst);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn show_toast_at(text: &str, is_warning: bool, pos: &str) {
    let prev = ACTIVE_TOAST.swap(0, Ordering::SeqCst);
    if prev != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(prev as *mut _));
        }
    }
    unsafe {
        let hdc = GetDC(None);
        let dpi = if !hdc.0.is_null() {
            let d = GetDeviceCaps(hdc, LOGPIXELSX);
            let _ = ReleaseDC(None, hdc);
            d
        } else {
            96
        };
        let scale = if dpi > 0 { (dpi as f32 / 96.0).clamp(1.0, 2.2) } else { 1.25 };
        let clean = text.replace(['\r', '\n'], "  ");
        let w = ((clean.chars().count().clamp(10, 48) as f32 * 8.0 + 48.0) * scale).round() as i32;
        let h = (34.0 * scale).round() as i32;

        let Ok(factory) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else { return };
        let Ok(dwrite) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else { return };
        let Ok(fmt) = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 12.0 * scale, w!("en-US")) else { return };
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(toast_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: TOAST_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let sw = GetSystemMetrics(SM_CXSCREEN).max(w + 40);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(h + 80);
        let (x, y) = match pos.trim().to_ascii_lowercase().as_str() {
            "top-left" => ((84.0 * scale).round() as i32, (14.0 * scale).round() as i32),
            "top-right" => (sw - w - (24.0 * scale).round() as i32, (14.0 * scale).round() as i32),
            "bottom-right" => (sw - w - (24.0 * scale).round() as i32, sh - h - (74.0 * scale).round() as i32),
            _ => ((sw - w) / 2, (14.0 * scale).round() as i32), // top-center (Smooth pill zone)
        };

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            TOAST_CLASS,
            w!("Takt Toast"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        ) else {
            return;
        };

        let dark = 1i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let round = DWMWCP_ROUND.0 as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let rim_bgr: u32 = 0x00362C27;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &rim_bgr as *const _ as *const _, 4);

        let accent = if is_warning {
            color(224, 168, 84, 1.0)
        } else {
            color(122, 162, 247, 1.0)
        };
        let st = Box::new(ToastState {
            text: clean,
            accent,
            scale,
            w,
            h,
            factory,
            fmt,
            rt: None,
            d2d_fail_count: 0,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(st) as isize);
        ACTIVE_TOAST.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = SetTimer(hwnd, TIMER_CLOSE, 1100, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
}

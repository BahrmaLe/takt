//! 120 Hz live GPU-composited macOS 4-direction 3-finger stage:
//! - Left / Right: 1:1 Spaces horizontal slide over blurred desktop wallpaper.
//! - Up: 1:1 Mission Control (all open windows in an aspect-preserving Exposé grid).
//! - Down: Collapse Mission Control, or 1:1 App Exposé (windows of the current app).
//!
//! Powered by DWM Thumbnails + Direct2D cached blurred wallpaper & frosted labels.
//! Zero blocking `DwmFlush()` calls inside `WM_TIMER`; 350 ms drag watchdog prevents stuck stages.

use crate::log::log_line;
use crate::wallpaper::{self, BlurredWallpaper};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::time::Instant;
use takt_win::{
    activate_window_reliably, compute_expose_layout, decide_commit_steps, dwm_source_offset,
    lerp_rect, resolve_target, rubber_band, to_visual, Spring1D, StripApp,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetDC, GetDeviceCaps,
    InvalidateRect, ReleaseDC, UpdateWindow, ValidateRect, HBRUSH, HGDIOBJ, LOGPIXELSX,
    PAINTSTRUCT,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SetFocus, UnregisterHotKey, MOD_NOREPEAT, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowLongW, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_EXSTYLE, HWND_TOPMOST, IDC_ARROW, SM_CXSCREEN,
    SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WM_APP, WM_CANCELMODE, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const STAGE_CLASS: PCWSTR = w!("TaktSwipeStageClass");
const SPRING_TIMER_ID: usize = 51;
const WATCHDOG_TIMER_ID: usize = 52;
const HIDE_TIMER_ID: usize = 53;
const HOTKEY_ESC_ID: i32 = 9101;
const WM_STAGE_KEEP_TOPMOST: u32 = WM_APP + 51;
const FRAME_MS: u32 = 8; // ~120 Hz
const WATCHDOG_MS: u32 = 350;
const HIDE_DELAY_MS: u32 = 32;
const HARD_MAX_ANIM_MS: u128 = 2500;
const HARD_MAX_DRAG_IDLE_MS: u128 = 450;

static ACTIVE_STAGE_HWND: AtomicIsize = AtomicIsize::new(0);
static STAGE_VISIBLE: AtomicBool = AtomicBool::new(false);
static ACTIVATION_GEN: AtomicU64 = AtomicU64::new(0);

/// Raises & focuses target window off the 120 Hz UI/animation thread so Chromium/Electron
/// `AttachThreadInput` stalls never hitch the spring release.
fn spawn_activate_window(target_hwnd: isize, stage_hwnd_raw: isize) {
    if target_hwnd == 0 {
        return;
    }
    let gen = ACTIVATION_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        activate_window_reliably(HWND(target_hwnd as *mut _));
        if ACTIVATION_GEN.load(Ordering::SeqCst) == gen && stage_hwnd_raw != 0 {
            unsafe {
                let stage = HWND(stage_hwnd_raw as *mut _);
                if IsWindowVisible(stage).as_bool() {
                    let _ = PostMessageW(
                        stage,
                        WM_STAGE_KEEP_TOPMOST,
                        WPARAM(gen as usize),
                        LPARAM(0),
                    );
                }
            }
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposeMode {
    MissionControl,
    AppExpose,
}

struct ThumbEntry {
    app_idx: usize,
    thumb: isize,
    rect: (i32, i32, i32, i32),
    src_w: i32,
    src_h: i32,
    src_off_x: i32,
    src_off_y: i32,
    rel_slot: i32,
    is_wrap_pair: bool,
}

fn query_src_offset(hwnd: HWND, ext_rect: (i32, i32, i32, i32)) -> (i32, i32) {
    unsafe {
        if !IsZoomed(hwnd).as_bool() {
            return (0, 0);
        }
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_ok() {
            dwm_source_offset(true, (wr.left, wr.top, wr.right, wr.bottom), ext_rect)
        } else {
            (0, 0)
        }
    }
}

enum StagePhase {
    Idle,
    HorizDragging {
        visual_offset: f32,
        drag_base_vis: f32,
        start_raw_vis: f32,
        last_raw_off: f32,
    },
    HorizAnimating {
        spring: Spring1D,
        target_idx: usize,
        last_tick: Instant,
    },
    ExposeDragging {
        mode: ExposeMode,
        progress: f32,
        expose_rects: Vec<(i32, i32, i32, i32)>,
        is_collapsing: bool,
        last_raw: f32,
    },
    ExposeAnimating {
        mode: ExposeMode,
        spring: Spring1D,
        expose_rects: Vec<(i32, i32, i32, i32)>,
        open_on_finish: bool,
        activate_idx: Option<usize>,
        last_tick: Instant,
    },
    ExposeOpen {
        mode: ExposeMode,
        expose_rects: Vec<(i32, i32, i32, i32)>,
        hovered: Option<usize>,
        selected: usize,
    },
    Hiding,
}

struct StageState {
    apps: Vec<StripApp>,
    active_idx: usize,
    mon_w: i32,
    mon_h: i32,
    scale: f32,
    gutter_px: i32,
    wrap: bool,
    natural: bool,
    thumbs: Vec<ThumbEntry>,
    phase: StagePhase,
    visible: bool,
    interactive: bool,
    esc_hotkey_registered: bool,
    d2d_factory: Option<ID2D1Factory>,
    label_fmt: Option<IDWriteTextFormat>,
    header_fmt: Option<IDWriteTextFormat>,
    rt: Option<ID2D1HwndRenderTarget>,
    rt_size: (u32, u32),
    high_res_timer: bool,
    preactivated_hwnd: isize,
    last_painted_overlay: f32,
    wp_data: Option<BlurredWallpaper>,
    wp_bitmap: Option<ID2D1Bitmap>,
    wp_sharp_bitmap: Option<ID2D1Bitmap>,
    wp_sig: u64,
    d2d_fail_count: u8,
    phase_started: Instant,
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn current_dpi_scale() -> f32 {
    unsafe {
        let hdc = GetDC(None);
        let dpi = if !hdc.0.is_null() {
            let d = GetDeviceCaps(hdc, LOGPIXELSX);
            let _ = ReleaseDC(None, hdc);
            d
        } else {
            96
        };
        if dpi > 0 {
            (dpi as f32 / 96.0).clamp(1.0, 2.5)
        } else {
            1.0
        }
    }
}

fn clamped_visual_offset(
    raw_vis: f32,
    active_idx: usize,
    len: usize,
    wrap: bool,
) -> f32 {
    if wrap || len <= 1 {
        return raw_vis.clamp(-2.2, 2.2);
    }
    if active_idx == 0 && raw_vis > 0.0 {
        rubber_band(raw_vis)
    } else if active_idx + 1 >= len && raw_vis < 0.0 {
        rubber_band(raw_vis)
    } else {
        raw_vis.clamp(-2.2, 2.2)
    }
}

fn raise_stage_focus(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let my_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        if attached {
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        }
    }
}

fn hit_test_rect(rects: &[(i32, i32, i32, i32)], x: i32, y: i32, scale: f32) -> Option<usize> {
    let pad = (28.0 * scale).round() as i32;
    for (i, &(l, t, r, b)) in rects.iter().enumerate() {
        // Include label pill strip directly underneath the preview tile.
        if x >= l && x <= r && y >= t && y <= b + pad {
            return Some(i);
        }
    }
    None
}

fn pick_neighbor_tile(rects: &[(i32, i32, i32, i32)], cur: usize, dx: f32, dy: f32) -> usize {
    let Some(&(cl, ct, cr, cb)) = rects.get(cur) else {
        return 0;
    };
    let cx = (cl + cr) as f32 * 0.5;
    let cy = (ct + cb) as f32 * 0.5;
    let mut best = cur;
    let mut best_score = f32::INFINITY;
    for (i, &(l, t, r, b)) in rects.iter().enumerate() {
        if i == cur {
            continue;
        }
        let vx = (l + r) as f32 * 0.5 - cx;
        let vy = (t + b) as f32 * 0.5 - cy;
        let dot = vx * dx + vy * dy;
        if dot <= 10.0 {
            continue;
        }
        let perp = (vx * dy - vy * dx).abs();
        let score = dot + perp * 2.2;
        if score < best_score {
            best_score = score;
            best = i;
        }
    }
    best
}

pub(crate) fn compute_expose_z_registration_order(
    apps: &[StripApp],
    z_order_hwnds: &[isize],
    active_idx: usize,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..apps.len()).filter(|&i| i != active_idx).collect();
    order.sort_by_key(|&i| {
        let hwnd = apps[i].hwnd;
        let z_rank = z_order_hwnds
            .iter()
            .position(|&h| h == hwnd)
            .unwrap_or(usize::MAX);
        (std::cmp::Reverse(z_rank), i)
    });
    if active_idx < apps.len() {
        order.push(active_idx);
    }
    order
}

impl StageState {
    fn set_high_res_timer(&mut self, on: bool) {
        if self.high_res_timer == on {
            return;
        }
        self.high_res_timer = on;
        unsafe {
            if on {
                let _ = timeBeginPeriod(1);
            } else {
                let _ = timeEndPeriod(1);
            }
        }
    }

    fn clear_thumbs(&mut self) {
        unsafe {
            for t in self.thumbs.drain(..) {
                let _ = DwmUnregisterThumbnail(t.thumb);
            }
        }
    }

    fn set_interactive(&mut self, stage_hwnd: HWND, interactive: bool) {
        if self.interactive == interactive {
            return;
        }
        self.interactive = interactive;
        unsafe {
            let mut ex = GetWindowLongW(stage_hwnd, GWL_EXSTYLE) as u32;
            if interactive {
                ex &= !(WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0);
                let _ = SetWindowLongW(stage_hwnd, GWL_EXSTYLE, ex as i32);
                if self.visible {
                    let _ = ShowWindow(stage_hwnd, SW_SHOW);
                    raise_stage_focus(stage_hwnd);
                }
                if !self.esc_hotkey_registered {
                    self.esc_hotkey_registered = RegisterHotKey(
                        stage_hwnd,
                        HOTKEY_ESC_ID,
                        MOD_NOREPEAT,
                        VK_ESCAPE.0 as u32,
                    )
                    .is_ok();
                }
            } else {
                if self.esc_hotkey_registered {
                    let _ = UnregisterHotKey(stage_hwnd, HOTKEY_ESC_ID);
                    self.esc_hotkey_registered = false;
                }
                ex |= WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0;
                let _ = SetWindowLongW(stage_hwnd, GWL_EXSTYLE, ex as i32);
                let _ = SetWindowPos(
                    stage_hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn refresh_wallpaper(&mut self) {
        if let Some(wp) = wallpaper::load_if_changed(self.wp_sig) {
            self.wp_sig = wp.signature;
            self.wp_data = Some(wp);
            self.wp_bitmap = None;
            self.wp_sharp_bitmap = None;
        }
    }

    fn ensure_rt(&mut self, hwnd: HWND) -> Option<ID2D1HwndRenderTarget> {
        let want = (self.mon_w.max(1) as u32, self.mon_h.max(1) as u32);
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
        let factory = self.d2d_factory.as_ref()?;
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: want.0,
                    height: want.1,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            let rt = match factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) {
                Ok(r) => r,
                Err(e) => {
                    log_line(&format!("swipe_stage: CreateHwndRenderTarget failed: {e:?}"));
                    return None;
                }
            };
            self.rt = Some(rt.clone());
            self.rt_size = want;
            self.wp_bitmap = None;
            self.wp_sharp_bitmap = None;
            Some(rt)
        }
    }

    fn ensure_wp_bitmaps(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
    ) -> (Option<ID2D1Bitmap>, Option<ID2D1Bitmap>) {
        let Some(wp) = self.wp_data.as_ref() else {
            return (None, None);
        };
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        if self.wp_bitmap.is_none() {
            self.wp_bitmap = unsafe {
                rt.CreateBitmap(
                    D2D_SIZE_U {
                        width: wp.width,
                        height: wp.height,
                    },
                    Some(wp.bgra.as_ptr() as *const _),
                    wp.width * 4,
                    &props,
                )
                .ok()
            };
        }
        if self.wp_sharp_bitmap.is_none() {
            self.wp_sharp_bitmap = unsafe {
                rt.CreateBitmap(
                    D2D_SIZE_U {
                        width: wp.sharp_width,
                        height: wp.sharp_height,
                    },
                    Some(wp.sharp_bgra.as_ptr() as *const _),
                    wp.sharp_width * 4,
                    &props,
                )
                .ok()
            };
        }
        (self.wp_bitmap.clone(), self.wp_sharp_bitmap.clone())
    }

    fn paint(&mut self, hwnd: HWND) -> bool {
        if self.d2d_fail_count >= 2 {
            return false;
        }
        self.refresh_wallpaper();
        let Some(rt) = self.ensure_rt(hwnd) else {
            self.d2d_fail_count = self.d2d_fail_count.saturating_add(1);
            return false;
        };
        let (wp_bmp, wp_sharp_bmp) = self.ensure_wp_bitmaps(&rt);
        let s = self.scale;
        let mw = self.mon_w as f32;
        let mh = self.mon_h as f32;

        let blur_mix = match &self.phase {
            StagePhase::ExposeDragging { progress, .. } => progress.clamp(0.0, 1.0),
            StagePhase::ExposeAnimating { spring, .. } => spring.pos.clamp(0.0, 1.0),
            StagePhase::ExposeOpen { .. } => 1.0,
            _ => 1.0,
        };

        unsafe {
            rt.BeginDraw();
            let dst_rect = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: mw,
                bottom: mh,
            };
            if blur_mix < 0.995 {
                if let Some(sbmp) = &wp_sharp_bmp {
                    rt.DrawBitmap(
                        sbmp,
                        Some(&dst_rect),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else {
                    rt.Clear(Some(&color(18, 22, 34, 1.0)));
                }
            }
            if blur_mix > 0.005 {
                if let Some(bmp) = &wp_bmp {
                    rt.DrawBitmap(
                        bmp,
                        Some(&dst_rect),
                        blur_mix,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else if blur_mix >= 0.995 {
                    rt.Clear(Some(&color(18, 22, 34, 1.0)));
                }
            }

            // Extra gentle translucent dark scrim in Exposé for crisp foreground separation.
            let expose_alpha = match &self.phase {
                StagePhase::ExposeDragging { progress, .. } => *progress * 0.22,
                StagePhase::ExposeAnimating { spring, .. } => spring.pos.clamp(0.0, 1.0) * 0.22,
                StagePhase::ExposeOpen { .. } => 0.22,
                _ => 0.0,
            };
            if expose_alpha > 0.005 {
                if let Ok(scrim) = rt.CreateSolidColorBrush(&color(10, 13, 20, expose_alpha), None) {
                    rt.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: mw,
                            bottom: mh,
                        },
                        &scrim,
                    );
                }
            }

            // Draw mode header pill & per-tile frosted app labels + hover highlight during Exposé.
            let expose_info = match &self.phase {
                StagePhase::ExposeOpen {
                    mode,
                    expose_rects,
                    hovered,
                    selected,
                } => Some((*mode, expose_rects.as_slice(), 1.0f32, *hovered, Some(*selected))),
                StagePhase::ExposeDragging {
                    mode,
                    progress,
                    expose_rects,
                    ..
                } => Some((*mode, expose_rects.as_slice(), *progress, None, None)),
                StagePhase::ExposeAnimating {
                    mode,
                    spring,
                    expose_rects,
                    ..
                } => Some((
                    *mode,
                    expose_rects.as_slice(),
                    spring.pos.clamp(0.0, 1.0),
                    None,
                    None,
                )),
                _ => None,
            };

            if let Some((mode, rects, alpha, hovered, selected)) = expose_info {
                if alpha > 0.15 {
                    let text_a = ((alpha - 0.15) / 0.85).clamp(0.0, 1.0);
                    // Top frosted mode pill
                    if let (Some(hfmt), Ok(pill_bg), Ok(pill_fg)) = (
                        self.header_fmt.as_ref(),
                        rt.CreateSolidColorBrush(&color(20, 24, 34, 0.72 * text_a), None),
                        rt.CreateSolidColorBrush(&color(235, 242, 255, 0.92 * text_a), None),
                    ) {
                        let title = match mode {
                            ExposeMode::MissionControl => "Mission Control".to_string(),
                            ExposeMode::AppExpose => self
                                .apps
                                .first()
                                .map(|a| format!("App Exposé · {}", a.label))
                                .unwrap_or_else(|| "App Exposé".to_string()),
                        };
                        let w_title: Vec<u16> = title.encode_utf16().collect();
                        let pill_w = (title.chars().count() as f32 * 8.2 * s + 36.0 * s)
                            .clamp(140.0 * s, 420.0 * s);
                        let pill_h = 30.0 * s;
                        let px = (mw - pill_w) * 0.5;
                        let py = 18.0 * s;
                        let pr = D2D_RECT_F {
                            left: px,
                            top: py,
                            right: px + pill_w,
                            bottom: py + pill_h,
                        };
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: pr,
                                radiusX: 15.0 * s,
                                radiusY: 15.0 * s,
                            },
                            &pill_bg,
                        );
                        rt.DrawText(
                            &w_title,
                            hfmt,
                            &pr,
                            &pill_fg,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }

                    // Per-window selection halo & frosted label pills
                    if let (Some(lfmt), Ok(lbl_bg), Ok(lbl_fg), Ok(ring_b), Ok(glow_b)) = (
                        self.label_fmt.as_ref(),
                        rt.CreateSolidColorBrush(&color(18, 22, 30, 0.80 * text_a), None),
                        rt.CreateSolidColorBrush(&color(240, 244, 250, 0.96 * text_a), None),
                        rt.CreateSolidColorBrush(&color(96, 165, 250, 0.95 * text_a), None),
                        rt.CreateSolidColorBrush(&color(96, 165, 250, 0.16 * text_a), None),
                    ) {
                        let highlight_idx = hovered.or(selected);
                        for (i, &(l, t, r, b)) in rects.iter().enumerate() {
                            if highlight_idx == Some(i) {
                                let pad = 4.0 * s;
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: l as f32 - pad,
                                        top: t as f32 - pad,
                                        right: r as f32 + pad,
                                        bottom: b as f32 + pad,
                                    },
                                    radiusX: 10.0 * s,
                                    radiusY: 10.0 * s,
                                };
                                rt.FillRoundedRectangle(&rr, &glow_b);
                                rt.DrawRoundedRectangle(&rr, &ring_b, 2.5 * s, None);
                            }
                            if let Some(app) = self.apps.get(i) {
                                let pill_h = 22.0 * s;
                                let max_w = (r - l).max(60) as f32;
                                let est_w = (app.label.chars().count() as f32 * 7.2 * s + 22.0 * s)
                                    .clamp(68.0 * s, max_w);
                                let cx = (l + r) as f32 * 0.5;
                                let top_y = b as f32 + 6.0 * s;
                                let pr = D2D_RECT_F {
                                    left: cx - est_w * 0.5,
                                    top: top_y,
                                    right: cx + est_w * 0.5,
                                    bottom: (top_y + pill_h).min(mh - 2.0),
                                };
                                rt.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: pr,
                                        radiusX: 11.0 * s,
                                        radiusY: 11.0 * s,
                                    },
                                    &lbl_bg,
                                );
                                let w_lbl: Vec<u16> = app.label.encode_utf16().collect();
                                rt.DrawText(
                                    &w_lbl,
                                    lfmt,
                                    &pr,
                                    &lbl_fg,
                                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                    DWRITE_MEASURING_MODE_NATURAL,
                                );
                            }
                        }
                    }
                }
            }

            let res = rt.EndDraw(None, None);
            if let Err(e) = res {
                self.d2d_fail_count = self.d2d_fail_count.saturating_add(1);
                log_line(&format!(
                    "swipe_stage: EndDraw failed (#{}): {e:?}",
                    self.d2d_fail_count
                ));
                self.rt = None;
                self.rt_size = (0, 0);
                self.wp_bitmap = None;
                self.wp_sharp_bitmap = None;
                return false;
            }
        }
        self.d2d_fail_count = 0;
        self.last_painted_overlay = match &self.phase {
            StagePhase::ExposeDragging { progress, .. } => *progress,
            StagePhase::ExposeAnimating { spring, .. } => spring.pos.clamp(0.0, 1.0),
            StagePhase::ExposeOpen { .. } => 1.0,
            _ => -1.0,
        };
        true
    }

    fn apply_visual_offset(&mut self, visual_offset: f32) {
        let stride = (self.mon_w + self.gutter_px) as f32;
        let base_shift = visual_offset * stride;

        for t in &mut self.thumbs {
            if t.is_wrap_pair {
                t.rel_slot = if visual_offset <= 0.0 { 1 } else { -1 };
            }
            let (l, top, r, b) = t.rect;
            let raw_w = (r - l).max(1);
            let raw_h = (b - top).max(1);
            let tile_x = l + (t.rel_slot as f32 * stride + base_shift).round() as i32;

            // Hardware GPU clipping with CONSTANT `rcSource` eliminates per-frame integer shimmer.
            let props = if tile_x + raw_w <= 0
                || tile_x >= self.mon_w
                || top + raw_h <= 0
                || top >= self.mon_h
            {
                DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_VISIBLE,
                    fVisible: false.into(),
                    ..Default::default()
                }
            } else {
                DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION
                        | DWM_TNP_RECTSOURCE
                        | DWM_TNP_OPACITY
                        | DWM_TNP_VISIBLE
                        | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: RECT {
                        left: tile_x,
                        top,
                        right: tile_x + raw_w,
                        bottom: top + raw_h,
                    },
                    rcSource: RECT {
                        left: t.src_off_x,
                        top: t.src_off_y,
                        right: t.src_off_x + t.src_w.max(1),
                        bottom: t.src_off_y + t.src_h.max(1),
                    },
                    opacity: 255,
                    fVisible: true.into(),
                    fSourceClientAreaOnly: false.into(),
                }
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(t.thumb, &props);
            }
        }
    }

    fn apply_expose_progress(
        &self,
        expose_rects: &[(i32, i32, i32, i32)],
        progress: f32,
        _focus_idx: Option<usize>,
        _is_opening: bool,
    ) {
        let p = progress.clamp(0.0, 1.0);
        // Keep ALL windows opaque in real Z-order throughout open & collapse so background
        // windows stay naturally behind the selected winner with zero pop on SW_HIDE.
        for t in &self.thumbs {
            let Some(app) = self.apps.get(t.app_idx) else {
                continue;
            };
            let Some(&dst) = expose_rects.get(t.app_idx) else {
                continue;
            };
            let (dl, dt, dr, db) = lerp_rect(app.rect, dst, p);
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_RECTSOURCE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: dl,
                    top: dt,
                    right: dr.max(dl + 1),
                    bottom: db.max(dt + 1),
                },
                rcSource: RECT {
                    left: t.src_off_x,
                    top: t.src_off_y,
                    right: t.src_off_x + t.src_w.max(1),
                    bottom: t.src_off_y + t.src_h.max(1),
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(t.thumb, &props);
            }
        }
    }

    fn push_thumb(
        &mut self,
        stage_hwnd: HWND,
        seen_hwnds: &mut HashSet<isize>,
        app_idx: usize,
        src_hwnd: isize,
        rect: (i32, i32, i32, i32),
        rel_slot: i32,
        is_wrap_pair: bool,
        check_zoom_offset: bool,
    ) {
        if src_hwnd == 0 || !seen_hwnds.insert(src_hwnd) {
            return;
        }
        unsafe {
            let Ok(thumb) = DwmRegisterThumbnail(stage_hwnd, HWND(src_hwnd as *mut _)) else {
                return;
            };
            let (src_w, src_h) = match DwmQueryThumbnailSourceSize(thumb) {
                Ok(sz) if sz.cx > 0 && sz.cy > 0 => (sz.cx, sz.cy),
                _ => {
                    let (l, t, r, b) = rect;
                    ((r - l).max(1), (b - t).max(1))
                }
            };
            let (src_off_x, src_off_y) = if check_zoom_offset {
                query_src_offset(HWND(src_hwnd as *mut _), rect)
            } else {
                (0, 0)
            };
            self.thumbs.push(ThumbEntry {
                app_idx,
                thumb,
                rect,
                src_w,
                src_h,
                src_off_x,
                src_off_y,
                rel_slot,
                is_wrap_pair,
            });
        }
    }

    fn register_neighbors(&mut self, stage_hwnd: HWND) {
        self.clear_thumbs();
        let len = self.apps.len();
        if len == 0 {
            return;
        }
        let mut seen_hwnds = HashSet::new();
        let rel_order: &[i32] = if len == 2 && self.wrap {
            &[0, 1]
        } else {
            &[0, 1, -1, 2, -2]
        };
        let is_wrap_len2 = len == 2 && self.wrap;

        for &rel in rel_order {
            let idx = if self.wrap {
                ((self.active_idx as i32 + rel).rem_euclid(len as i32)) as usize
            } else {
                let raw = self.active_idx as i32 + rel;
                if raw < 0 || raw >= len as i32 {
                    continue;
                }
                raw as usize
            };
            let (hwnd, rect) = (self.apps[idx].hwnd, self.apps[idx].rect);
            self.push_thumb(
                stage_hwnd,
                &mut seen_hwnds,
                idx,
                hwnd,
                rect,
                rel,
                is_wrap_len2 && rel != 0,
                true,
            );
        }
    }

    fn register_all_for_expose(&mut self, stage_hwnd: HWND, z_order_hwnds: &[isize]) {
        self.clear_thumbs();
        let mut seen_hwnds = HashSet::new();
        // Register bottommost real desktop window first, active_idx LAST so it sits on top on frame 0.
        let order = compute_expose_z_registration_order(&self.apps, z_order_hwnds, self.active_idx);
        for idx in order {
            let (hwnd, rect) = (self.apps[idx].hwnd, self.apps[idx].rect);
            self.push_thumb(stage_hwnd, &mut seen_hwnds, idx, hwnd, rect, 0, false, true);
        }
    }

    fn promote_thumb_to_top(
        &mut self,
        stage_hwnd: HWND,
        winner_idx: usize,
        current_rect: (i32, i32, i32, i32),
    ) {
        let Some(pos) = self.thumbs.iter().position(|t| t.app_idx == winner_idx) else {
            return;
        };
        if pos + 1 == self.thumbs.len() {
            return;
        }
        let Some(app) = self.apps.get(winner_idx) else {
            return;
        };
        let old = &self.thumbs[pos];
        let (src_w, src_h, src_off_x, src_off_y) =
            (old.src_w, old.src_h, old.src_off_x, old.src_off_y);
        unsafe {
            // Atomic zero-gap Z-promotion: register & place replacement on top BEFORE unregistering old.
            let Ok(new_thumb) = DwmRegisterThumbnail(stage_hwnd, HWND(app.hwnd as *mut _)) else {
                return;
            };
            let (dl, dt, dr, db) = current_rect;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_RECTSOURCE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: dl,
                    top: dt,
                    right: dr.max(dl + 1),
                    bottom: db.max(dt + 1),
                },
                rcSource: RECT {
                    left: src_off_x,
                    top: src_off_y,
                    right: src_off_x + src_w.max(1),
                    bottom: src_off_y + src_h.max(1),
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
            };
            let _ = DwmUpdateThumbnailProperties(new_thumb, &props);
            self.thumbs.push(ThumbEntry {
                app_idx: winner_idx,
                thumb: new_thumb,
                rect: current_rect,
                src_w,
                src_h,
                src_off_x,
                src_off_y,
                rel_slot: 0,
                is_wrap_pair: false,
            });
            let removed = self.thumbs.remove(pos);
            let _ = DwmUnregisterThumbnail(removed.thumb);
        }
    }

    fn begin_hide(&mut self, stage_hwnd: HWND, activate_target: Option<usize>) {
        unsafe {
            let _ = KillTimer(stage_hwnd, SPRING_TIMER_ID);
            let _ = KillTimer(stage_hwnd, WATCHDOG_TIMER_ID);
        }
        self.set_interactive(stage_hwnd, false);
        if let Some(idx) = activate_target {
            let target_hwnd = self.apps.get(idx).map(|a| a.hwnd).unwrap_or(0);
            let already_fg =
                target_hwnd != 0 && unsafe { GetForegroundWindow().0 as isize } == target_hwnd;
            if already_fg {
                self.finalize_hide(stage_hwnd);
                return;
            }
            if target_hwnd != 0 {
                spawn_activate_window(target_hwnd, stage_hwnd.0 as isize);
            }
            self.phase = StagePhase::Hiding;
            self.phase_started = Instant::now();
            unsafe {
                let _ = SetTimer(stage_hwnd, HIDE_TIMER_ID, HIDE_DELAY_MS, None);
            }
        } else {
            self.finalize_hide(stage_hwnd);
        }
    }

    fn finalize_hide(&mut self, stage_hwnd: HWND) {
        ACTIVATION_GEN.fetch_add(1, Ordering::SeqCst);
        unsafe {
            let _ = KillTimer(stage_hwnd, SPRING_TIMER_ID);
            let _ = KillTimer(stage_hwnd, WATCHDOG_TIMER_ID);
            let _ = KillTimer(stage_hwnd, HIDE_TIMER_ID);
        }
        self.set_interactive(stage_hwnd, false);
        // Hide the stage window FIRST so bare blurred wallpaper never flashes during thumbnail teardown.
        if self.visible {
            self.visible = false;
            STAGE_VISIBLE.store(false, Ordering::Release);
            unsafe {
                let _ = ShowWindow(stage_hwnd, SW_HIDE);
            }
        } else {
            STAGE_VISIBLE.store(false, Ordering::Release);
        }
        self.clear_thumbs();
        self.phase = StagePhase::Idle;
        self.phase_started = Instant::now();
        self.preactivated_hwnd = 0;
        self.set_high_res_timer(false);
    }

    fn start_expose_collapse(&mut self, stage_hwnd: HWND, activate_idx: Option<usize>) {
        let (mode, rects, cur_progress) = match &self.phase {
            StagePhase::ExposeOpen {
                mode, expose_rects, ..
            } => (*mode, expose_rects.clone(), 1.0),
            StagePhase::ExposeDragging {
                mode,
                expose_rects,
                progress,
                ..
            } => (*mode, expose_rects.clone(), *progress),
            StagePhase::ExposeAnimating {
                mode,
                expose_rects,
                spring,
                ..
            } => (*mode, expose_rects.clone(), spring.pos.clamp(0.0, 1.0)),
            _ => return,
        };
        let winner = activate_idx
            .unwrap_or(self.active_idx)
            .min(self.apps.len().saturating_sub(1));
        let winner_info = self
            .apps
            .get(winner)
            .zip(rects.get(winner))
            .map(|(app, &dst)| (app.rect, app.hwnd, dst));
        if let Some((app_rect, app_hwnd, dst)) = winner_info {
            let cur_rect = lerp_rect(app_rect, dst, cur_progress);
            self.promote_thumb_to_top(stage_hwnd, winner, cur_rect);
            if activate_idx.is_some()
                && self.visible
                && app_hwnd != 0
                && app_hwnd != self.preactivated_hwnd
            {
                spawn_activate_window(app_hwnd, stage_hwnd.0 as isize);
                self.preactivated_hwnd = app_hwnd;
            }
        }
        self.set_interactive(stage_hwnd, false);
        self.phase = StagePhase::ExposeAnimating {
            mode,
            spring: Spring1D::new_monotonic(cur_progress, -1.6, 0.0),
            expose_rects: rects,
            open_on_finish: false,
            activate_idx: Some(winner),
            last_tick: Instant::now(),
        };
        self.phase_started = Instant::now();
        unsafe {
            let _ = KillTimer(stage_hwnd, WATCHDOG_TIMER_ID);
            let _ = SetTimer(stage_hwnd, SPRING_TIMER_ID, FRAME_MS, None);
        }
    }

    fn check_hard_watchdog(&mut self, hwnd: HWND) {
        match self.phase {
            StagePhase::Idle => {
                if self.visible {
                    log_line("swipe_stage: idle-while-visible watchdog force-hide");
                    self.finalize_hide(hwnd);
                }
            }
            StagePhase::HorizDragging { .. } | StagePhase::ExposeDragging { .. } => {
                if self.phase_started.elapsed().as_millis() >= HARD_MAX_DRAG_IDLE_MS {
                    self.watchdog_fire(hwnd);
                }
            }
            StagePhase::HorizAnimating { .. }
            | StagePhase::ExposeAnimating { .. }
            | StagePhase::Hiding => {
                if self.phase_started.elapsed().as_millis() >= HARD_MAX_ANIM_MS {
                    log_line("swipe_stage: hard 2.5s watchdog force-hide");
                    self.finalize_hide(hwnd);
                }
            }
            StagePhase::ExposeOpen { .. } => {
                if !self.visible {
                    log_line("swipe_stage: expose-open-while-hidden watchdog force-hide");
                    self.finalize_hide(hwnd);
                }
            }
        }
    }

    fn watchdog_fire(&mut self, stage_hwnd: HWND) {
        match &self.phase {
            StagePhase::HorizDragging { last_raw_off, .. } => {
                let off = *last_raw_off;
                drop(end_drag_on_state(self, stage_hwnd, off, 0.0));
            }
            StagePhase::ExposeDragging {
                last_raw, ..
            } => {
                let raw = *last_raw;
                end_expose_drag_on_state(self, stage_hwnd, raw, 0.0);
            }
            _ => unsafe {
                let _ = KillTimer(stage_hwnd, WATCHDOG_TIMER_ID);
            },
        }
    }
}

fn end_drag_on_state(
    st: &mut StageState,
    hwnd: HWND,
    raw_offset: f32,
    raw_velocity: f32,
) -> Option<(usize, Vec<StripApp>)> {
    unsafe {
        let _ = KillTimer(hwnd, WATCHDOG_TIMER_ID);
    }
    let cur_vis = match st.phase {
        StagePhase::HorizDragging { visual_offset, .. } => visual_offset,
        _ => return None,
    };
    let len = st.apps.len();
    if len == 0 {
        st.finalize_hide(hwnd);
        return None;
    }

    // Use actual current visual offset (preserves mid-spring grab accuracy!) + flick velocity.
    let eff_raw_off = to_visual(cur_vis, st.natural);
    let _ = raw_offset;
    let desired_steps = decide_commit_steps(eff_raw_off, raw_velocity, st.natural);
    let target_idx = resolve_target(len, st.active_idx, desired_steps, st.wrap);
    let actual_steps = if len <= 1 {
        0
    } else if st.wrap {
        desired_steps
    } else {
        target_idx as i32 - st.active_idx as i32
    };
    let target_pos = -(actual_steps as f32);
    let vis_vel = to_visual(raw_velocity, st.natural).clamp(-7.0, 7.0);

    st.phase = StagePhase::HorizAnimating {
        spring: Spring1D::new_monotonic(cur_vis, vis_vel, target_pos),
        target_idx,
        last_tick: Instant::now(),
    };
    st.phase_started = Instant::now();
    // Pre-activate committed target OFF-THREAD behind TOPMOST stage (0.0 ms UI hitch!).
    if st.visible {
        let target_hwnd = st.apps.get(target_idx).map(|a| a.hwnd).unwrap_or(0);
        if target_hwnd != 0 && target_hwnd != st.preactivated_hwnd {
            spawn_activate_window(target_hwnd, hwnd.0 as isize);
            st.preactivated_hwnd = target_hwnd;
        }
    }
    unsafe {
        let _ = SetTimer(hwnd, SPRING_TIMER_ID, FRAME_MS, None);
    }
    let mut apps = st.apps.clone();
    for (i, a) in apps.iter_mut().enumerate() {
        a.active = i == target_idx;
    }
    Some((target_idx, apps))
}

fn end_expose_drag_on_state(
    st: &mut StageState,
    hwnd: HWND,
    raw_progress: f32,
    raw_velocity: f32,
) {
    unsafe {
        let _ = KillTimer(hwnd, WATCHDOG_TIMER_ID);
    }
    let (mode, rects, cur_progress, is_collapsing) = match &st.phase {
        StagePhase::ExposeDragging {
            mode,
            expose_rects,
            progress,
            is_collapsing,
            ..
        } => (*mode, expose_rects.clone(), *progress, *is_collapsing),
        _ => return,
    };

    let open_on_finish = if is_collapsing {
        !(raw_progress >= 0.22 || (raw_progress >= 0.05 && raw_velocity >= 0.65))
    } else {
        cur_progress >= 0.25 || (cur_progress >= 0.06 && raw_velocity >= 0.65)
    };
    let target = if open_on_finish { 1.0 } else { 0.0 };
    let init_vel = if is_collapsing {
        -raw_velocity.clamp(-7.0, 7.0)
    } else {
        raw_velocity.clamp(-7.0, 7.0)
    };

    st.phase = StagePhase::ExposeAnimating {
        mode,
        spring: Spring1D::new(cur_progress, init_vel, target),
        expose_rects: rects,
        open_on_finish,
        activate_idx: None,
        last_tick: Instant::now(),
    };
    st.phase_started = Instant::now();
    unsafe {
        let _ = SetTimer(hwnd, SPRING_TIMER_ID, FRAME_MS, None);
    }
}

unsafe extern "system" fn stage_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_STAGE_KEEP_TOPMOST => {
                if ACTIVATION_GEN.load(Ordering::SeqCst) as usize == wparam.0 && st.visible {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let painted_d2d = st.paint(hwnd);
                if !painted_d2d && !hdc.0.is_null() {
                    let brush = CreateSolidBrush(COLORREF(0x00221612));
                    let rc = RECT {
                        left: 0,
                        top: 0,
                        right: st.mon_w,
                        bottom: st.mon_h,
                    };
                    let _ = FillRect(hdc, &rc, brush);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
                let _ = EndPaint(hwnd, &ps);
                // Re-validate AFTER EndPaint so dropping a DXGI swapchain inside paint()
                // can never leave hwnd dirty and trigger an infinite 100% CPU WM_PAINT loop.
                let _ = ValidateRect(hwnd, None);
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == SPRING_TIMER_ID => {
                st.check_hard_watchdog(hwnd);
                if matches!(st.phase, StagePhase::Idle) {
                    return LRESULT(0);
                }
                enum TickOut {
                    Horiz { finished: bool, pos: f32, target_idx: usize },
                    Expose {
                        finished: bool,
                        pos: f32,
                        rects: Vec<(i32, i32, i32, i32)>,
                        mode: ExposeMode,
                        open_on_finish: bool,
                        activate_idx: Option<usize>,
                    },
                    None,
                }
                let out = match st.phase {
                    StagePhase::HorizAnimating {
                        ref mut spring,
                        target_idx,
                        ref mut last_tick,
                    } => {
                        let now = Instant::now();
                        let dt = now.duration_since(*last_tick).as_secs_f32();
                        *last_tick = now;
                        let finished = spring.step(dt);
                        TickOut::Horiz {
                            finished,
                            pos: spring.pos,
                            target_idx,
                        }
                    }
                    StagePhase::ExposeAnimating {
                        mode,
                        ref mut spring,
                        ref expose_rects,
                        open_on_finish,
                        activate_idx,
                        ref mut last_tick,
                    } => {
                        let now = Instant::now();
                        let dt = now.duration_since(*last_tick).as_secs_f32();
                        *last_tick = now;
                        let finished = spring.step(dt);
                        TickOut::Expose {
                            finished,
                            pos: spring.pos,
                            rects: expose_rects.clone(),
                            mode,
                            open_on_finish,
                            activate_idx,
                        }
                    }
                    _ => TickOut::None,
                };
                match out {
                    TickOut::Horiz {
                        finished,
                        pos,
                        target_idx,
                    } => {
                        st.apply_visual_offset(pos);
                        if finished {
                            st.begin_hide(hwnd, Some(target_idx));
                        }
                    }
                    TickOut::Expose {
                        finished,
                        pos,
                        rects,
                        mode,
                        open_on_finish,
                        activate_idx,
                    } => {
                        st.apply_expose_progress(&rects, pos, activate_idx, open_on_finish);
                        let p_clamped = pos.clamp(0.0, 1.0);
                        if (p_clamped - st.last_painted_overlay).abs() > 0.008 {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        if finished {
                            let _ = KillTimer(hwnd, SPRING_TIMER_ID);
                            if open_on_finish {
                                let sel = st.active_idx.min(rects.len().saturating_sub(1));
                                st.phase = StagePhase::ExposeOpen {
                                    mode,
                                    expose_rects: rects,
                                    hovered: None,
                                    selected: sel,
                                };
                                st.phase_started = Instant::now();
                                st.set_interactive(hwnd, true);
                                let _ = InvalidateRect(hwnd, None, false);
                            } else {
                                st.begin_hide(hwnd, activate_idx);
                            }
                        }
                    }
                    TickOut::None => {
                        let _ = KillTimer(hwnd, SPRING_TIMER_ID);
                    }
                }
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == WATCHDOG_TIMER_ID => {
                st.watchdog_fire(hwnd);
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == HIDE_TIMER_ID => {
                st.finalize_hide(hwnd);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                if let StagePhase::ExposeOpen {
                    ref expose_rects,
                    ref mut hovered,
                    ref mut selected,
                    ..
                } = st.phase
                {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let hit = hit_test_rect(expose_rects, x, y, st.scale);
                    if hit != *hovered {
                        *hovered = hit;
                        if let Some(i) = hit {
                            *selected = i;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let hit_opt = if let StagePhase::ExposeOpen {
                    ref expose_rects, ..
                } = st.phase
                {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    Some(hit_test_rect(expose_rects, x, y, st.scale))
                } else {
                    None
                };
                if let Some(hit) = hit_opt {
                    st.start_expose_collapse(hwnd, hit);
                    return LRESULT(0);
                }
            }
            WM_RBUTTONDOWN | WM_CANCELMODE => {
                if matches!(st.phase, StagePhase::ExposeOpen { .. }) {
                    st.start_expose_collapse(hwnd, None);
                    return LRESULT(0);
                }
            }
            WM_HOTKEY if wparam.0 as i32 == HOTKEY_ESC_ID => {
                if matches!(
                    st.phase,
                    StagePhase::ExposeOpen { .. } | StagePhase::ExposeDragging { .. }
                ) {
                    st.start_expose_collapse(hwnd, None);
                }
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wparam.0 as u16;
                if matches!(st.phase, StagePhase::ExposeOpen { .. }) {
                    if vk == VK_ESCAPE.0 {
                        st.start_expose_collapse(hwnd, None);
                        return LRESULT(0);
                    } else if vk == VK_RETURN.0 {
                        let sel = match &st.phase {
                            StagePhase::ExposeOpen {
                                hovered, selected, ..
                            } => hovered.unwrap_or(*selected),
                            _ => 0,
                        };
                        st.start_expose_collapse(hwnd, Some(sel));
                        return LRESULT(0);
                    } else if matches!(vk, x if x == VK_LEFT.0 || x == VK_RIGHT.0 || x == VK_UP.0 || x == VK_DOWN.0) {
                        if let StagePhase::ExposeOpen {
                            ref expose_rects,
                            ref mut selected,
                            ref mut hovered,
                            ..
                        } = st.phase
                        {
                            let (dx, dy) = if vk == VK_LEFT.0 {
                                (-1.0, 0.0)
                            } else if vk == VK_RIGHT.0 {
                                (1.0, 0.0)
                            } else if vk == VK_UP.0 {
                                (0.0, -1.0)
                            } else {
                                (0.0, 1.0)
                            };
                            let next = pick_neighbor_tile(expose_rects, *selected, dx, dy);
                            if next != *selected {
                                *selected = next;
                                *hovered = Some(next);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                }
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, SPRING_TIMER_ID);
                let _ = KillTimer(hwnd, WATCHDOG_TIMER_ID);
                let _ = KillTimer(hwnd, HIDE_TIMER_ID);
                st.set_high_res_timer(false);
                if st.esc_hotkey_registered {
                    let _ = UnregisterHotKey(hwnd, HOTKEY_ESC_ID);
                }
                st.clear_thumbs();
                ACTIVE_STAGE_HWND.store(0, Ordering::SeqCst);
                STAGE_VISIBLE.store(false, Ordering::Release);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_stage_hwnd() -> Option<HWND> {
    let existing = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        return Some(HWND(existing as *mut _));
    }
    unsafe {
        let mon_w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let mon_h = GetSystemMetrics(SM_CYSCREEN).max(480);
        let scale = current_dpi_scale();
        let gutter_px = (28.0 * scale).round() as i32;

        let Ok(hinst) = GetModuleHandleW(None) else {
            return None;
        };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(stage_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            lpszClassName: STAGE_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            STAGE_CLASS,
            w!("Takt Swipe Stage"),
            WS_POPUP,
            0,
            0,
            mon_w,
            mon_h,
            None,
            None,
            hinst,
            None,
        ) else {
            return None;
        };

        let d2d_factory: Option<ID2D1Factory> =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok();
        let dwrite: Option<IDWriteFactory> =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok();
        let (label_fmt, header_fmt) = if let Some(dw) = dwrite.as_ref() {
            let lf = dw
                .CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0 * scale,
                    w!(""),
                )
                .ok();
            if let Some(ref f) = lf {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            let hf = dw
                .CreateTextFormat(
                    w!("Segoe UI Variable Display"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.5 * scale,
                    w!(""),
                )
                .ok();
            if let Some(ref f) = hf {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            (lf, hf)
        } else {
            (None, None)
        };

        let st = Box::new(StageState {
            apps: Vec::new(),
            active_idx: 0,
            mon_w,
            mon_h,
            scale,
            gutter_px,
            wrap: true,
            natural: true,
            thumbs: Vec::new(),
            phase: StagePhase::Idle,
            visible: false,
            interactive: false,
            esc_hotkey_registered: false,
            d2d_factory,
            label_fmt,
            header_fmt,
            rt: None,
            rt_size: (0, 0),
            high_res_timer: false,
            preactivated_hwnd: 0,
            last_painted_overlay: -1.0,
            wp_data: None,
            wp_bitmap: None,
            wp_sharp_bitmap: None,
            wp_sig: 0,
            d2d_fail_count: 0,
            phase_started: Instant::now(),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(st) as isize);
        ACTIVE_STAGE_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        STAGE_VISIBLE.store(false, Ordering::Release);
        Some(hwnd)
    }
}

pub fn is_stage_visible() -> bool {
    STAGE_VISIBLE.load(Ordering::Acquire)
}

pub fn enforce_watchdog() {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if !ptr.is_null() {
            (*ptr).check_hard_watchdog(hwnd);
        }
    }
}

pub fn is_expose_open() -> bool {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return false;
    }
    unsafe {
        let ptr = GetWindowLongPtrW(HWND(raw as *mut _), GWLP_USERDATA) as *const StageState;
        !ptr.is_null() && matches!((*ptr).phase, StagePhase::ExposeOpen { .. })
    }
}

pub fn expose_mode() -> Option<ExposeMode> {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return None;
    }
    unsafe {
        let ptr = GetWindowLongPtrW(HWND(raw as *mut _), GWLP_USERDATA) as *const StageState;
        if ptr.is_null() {
            return None;
        }
        match (*ptr).phase {
            StagePhase::ExposeOpen { mode, .. }
            | StagePhase::ExposeDragging { mode, .. }
            | StagePhase::ExposeAnimating { mode, .. } => Some(mode),
            _ => None,
        }
    }
}

pub fn begin_or_grab(
    apps: Vec<StripApp>,
    active_idx: usize,
    raw_offset: f32,
    wrap: bool,
    natural: bool,
) -> Option<(usize, isize)> {
    begin_or_grab_inner(apps, active_idx, raw_offset, wrap, natural, true)
}

pub(crate) fn begin_or_grab_inner(
    apps: Vec<StripApp>,
    active_idx: usize,
    raw_offset: f32,
    wrap: bool,
    natural: bool,
    show_window: bool,
) -> Option<(usize, isize)> {
    let existing = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    let mid_spring = if existing != 0 {
        unsafe {
            let ptr = GetWindowLongPtrW(HWND(existing as *mut _), GWLP_USERDATA) as *const StageState;
            !ptr.is_null() && matches!((*ptr).phase, StagePhase::HorizAnimating { .. })
        }
    } else {
        false
    };
    if !mid_spring && apps.len() < 2 {
        return None;
    }

    let hwnd = ensure_stage_hwnd()?;
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return None;
        }
        let st = &mut *ptr;
        let _ = KillTimer(hwnd, SPRING_TIMER_ID);
        let _ = KillTimer(hwnd, HIDE_TIMER_ID);
        st.set_interactive(hwnd, false);

        let start_raw_vis = to_visual(raw_offset, natural);
        let was_horiz_anim = matches!(st.phase, StagePhase::HorizAnimating { .. });
        if !was_horiz_anim {
            st.d2d_fail_count = 0;
        }
        // Seamless mid-spring grab: preserve exact spring.pos with ZERO snap-back!
        let (drag_base_vis, cur_vis) = match st.phase {
            StagePhase::HorizAnimating { spring, .. } => (spring.pos, spring.pos),
            _ => {
                st.mon_w = GetSystemMetrics(SM_CXSCREEN).max(640);
                st.mon_h = GetSystemMetrics(SM_CYSCREEN).max(480);
                st.scale = current_dpi_scale();
                st.gutter_px = (28.0 * st.scale).round() as i32;
                st.apps = apps;
                st.active_idx = active_idx.min(st.apps.len() - 1);
                st.wrap = wrap;
                st.natural = natural;
                st.register_neighbors(hwnd);
                st.preactivated_hwnd = st.apps[st.active_idx].hwnd;
                let vis = clamped_visual_offset(start_raw_vis, st.active_idx, st.apps.len(), st.wrap);
                (0.0, vis)
            }
        };

        st.phase = StagePhase::HorizDragging {
            visual_offset: cur_vis,
            drag_base_vis,
            start_raw_vis,
            last_raw_off: raw_offset,
        };
        st.phase_started = Instant::now();
        st.apply_visual_offset(cur_vis);
        let _ = SetTimer(hwnd, WATCHDOG_TIMER_ID, WATCHDOG_MS, None);

        if show_window {
            st.set_high_res_timer(true);
            if !st.visible {
                st.visible = true;
                STAGE_VISIBLE.store(true, Ordering::Release);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    st.mon_w,
                    st.mon_h,
                    SWP_NOACTIVATE,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(hwnd, None, false);
                let _ = UpdateWindow(hwnd);
            } else if !was_horiz_anim {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        let cur = &st.apps[st.active_idx];
        Some((st.active_idx, cur.hwnd))
    }
}

pub fn update_drag(raw_offset: f32) {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        let (drag_base_vis, start_raw_vis) = match st.phase {
            StagePhase::HorizDragging {
                drag_base_vis,
                start_raw_vis,
                ..
            } => (drag_base_vis, start_raw_vis),
            _ => return,
        };
        let raw_vis = if drag_base_vis != 0.0 {
            drag_base_vis + (to_visual(raw_offset, st.natural) - start_raw_vis)
        } else {
            to_visual(raw_offset, st.natural)
        };
        let vis = clamped_visual_offset(raw_vis, st.active_idx, st.apps.len(), st.wrap);
        st.phase = StagePhase::HorizDragging {
            visual_offset: vis,
            drag_base_vis,
            start_raw_vis,
            last_raw_off: raw_offset,
        };
        st.phase_started = Instant::now();
        st.apply_visual_offset(vis);
        let _ = SetTimer(hwnd, WATCHDOG_TIMER_ID, WATCHDOG_MS, None);
    }
}

pub fn end_drag(raw_offset: f32, raw_velocity: f32) -> Option<(usize, Vec<StripApp>)> {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return None;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return None;
        }
        end_drag_on_state(&mut *ptr, hwnd, raw_offset, raw_velocity)
    }
}

pub fn begin_expose_drag(
    mode: ExposeMode,
    apps: Vec<StripApp>,
    active_idx: usize,
    raw_progress: f32,
    z_order_hwnds: &[isize],
) {
    begin_expose_drag_inner(mode, apps, active_idx, raw_progress, z_order_hwnds, true);
}

pub(crate) fn begin_expose_drag_inner(
    mode: ExposeMode,
    apps: Vec<StripApp>,
    active_idx: usize,
    raw_progress: f32,
    z_order_hwnds: &[isize],
    show_window: bool,
) {
    if apps.is_empty() {
        return;
    }
    let Some(hwnd) = ensure_stage_hwnd() else {
        return;
    };
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        let _ = KillTimer(hwnd, SPRING_TIMER_ID);
        let _ = KillTimer(hwnd, HIDE_TIMER_ID);
        st.set_interactive(hwnd, false);

        st.mon_w = GetSystemMetrics(SM_CXSCREEN).max(640);
        st.mon_h = GetSystemMetrics(SM_CYSCREEN).max(480);
        st.scale = current_dpi_scale();
        st.apps = apps;
        st.active_idx = active_idx.min(st.apps.len() - 1);
        let rects = compute_expose_layout(&st.apps, st.mon_w, st.mon_h, st.scale);
        let progress = raw_progress.clamp(0.0, 1.0);
        st.register_all_for_expose(hwnd, z_order_hwnds);
        st.preactivated_hwnd = st.apps[st.active_idx].hwnd;
        st.d2d_fail_count = 0;
        st.phase = StagePhase::ExposeDragging {
            mode,
            progress,
            expose_rects: rects.clone(),
            is_collapsing: false,
            last_raw: raw_progress,
        };
        st.phase_started = Instant::now();
        st.apply_expose_progress(&rects, progress, Some(st.active_idx), true);
        let _ = SetTimer(hwnd, WATCHDOG_TIMER_ID, WATCHDOG_MS, None);

        if show_window {
            st.set_high_res_timer(true);
            if !st.visible {
                st.visible = true;
                STAGE_VISIBLE.store(true, Ordering::Release);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    st.mon_w,
                    st.mon_h,
                    SWP_NOACTIVATE,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = InvalidateRect(hwnd, None, false);
            let _ = UpdateWindow(hwnd);
        }
    }
}

pub fn begin_expose_collapse_drag(raw_progress: f32) {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        let (mode, rects) = match &st.phase {
            StagePhase::ExposeOpen {
                mode, expose_rects, ..
            } => (*mode, expose_rects.clone()),
            _ => return,
        };
        let _ = KillTimer(hwnd, SPRING_TIMER_ID);
        st.set_interactive(hwnd, false);
        let progress = (1.0 - raw_progress).clamp(0.0, 1.0);
        st.phase = StagePhase::ExposeDragging {
            mode,
            progress,
            expose_rects: rects.clone(),
            is_collapsing: true,
            last_raw: raw_progress,
        };
        st.phase_started = Instant::now();
        st.apply_expose_progress(&rects, progress, Some(st.active_idx), false);
        let _ = SetTimer(hwnd, WATCHDOG_TIMER_ID, WATCHDOG_MS, None);
        if (progress - st.last_painted_overlay).abs() > 0.008 {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

pub fn update_expose_drag(raw_progress: f32) {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        let (mode, rects, is_collapsing) = match &st.phase {
            StagePhase::ExposeDragging {
                mode,
                expose_rects,
                is_collapsing,
                ..
            } => (*mode, expose_rects.clone(), *is_collapsing),
            _ => return,
        };
        let progress = if is_collapsing {
            (1.0 - raw_progress).clamp(0.0, 1.0)
        } else {
            raw_progress.clamp(0.0, 1.0)
        };
        st.phase = StagePhase::ExposeDragging {
            mode,
            progress,
            expose_rects: rects.clone(),
            is_collapsing,
            last_raw: raw_progress,
        };
        st.phase_started = Instant::now();
        st.apply_expose_progress(&rects, progress, Some(st.active_idx), !is_collapsing);
        let _ = SetTimer(hwnd, WATCHDOG_TIMER_ID, WATCHDOG_MS, None);
        if (progress - st.last_painted_overlay).abs() > 0.008 {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

pub fn end_expose_drag(raw_progress: f32, raw_velocity: f32) {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        end_expose_drag_on_state(&mut *ptr, hwnd, raw_progress, raw_velocity);
    }
}

pub fn promote_to_mission_control(
    apps: Vec<StripApp>,
    active_idx: usize,
    z_order_hwnds: &[isize],
) {
    if apps.is_empty() {
        return;
    }
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        st.apps = apps;
        st.active_idx = active_idx.min(st.apps.len() - 1);
        let rects = compute_expose_layout(&st.apps, st.mon_w, st.mon_h, st.scale);
        st.register_all_for_expose(hwnd, z_order_hwnds);
        st.phase = StagePhase::ExposeAnimating {
            mode: ExposeMode::MissionControl,
            spring: Spring1D::new(0.25, 2.0, 1.0),
            expose_rects: rects.clone(),
            open_on_finish: true,
            activate_idx: None,
            last_tick: Instant::now(),
        };
        st.phase_started = Instant::now();
        st.apply_expose_progress(&rects, 0.25, Some(st.active_idx), true);
        let _ = SetTimer(hwnd, SPRING_TIMER_ID, FRAME_MS, None);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

/// Pre-initializes the hidden stage HWND, Direct2D factory, and cached wallpaper data
/// without eagerly allocating a full-screen 2880×1800 DXGI swapchain at startup.
pub fn warmup() {
    let Some(hwnd) = ensure_stage_hwnd() else {
        return;
    };
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        st.refresh_wallpaper();
    }
}

pub fn cancel() {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
        if !ptr.is_null() {
            (*ptr).finalize_hide(hwnd);
        }
    }
}

pub fn destroy_swipe_stage() {
    let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut _));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    // Win32 HWNDs and ACTIVE_STAGE_HWND are process-global & thread-affine: serialize stage tests.
    static STAGE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn sample_apps(n: usize) -> Vec<StripApp> {
        (0..n)
            .map(|i| StripApp {
                hwnd: 0,
                label: format!("App {i}"),
                exe_name: format!("app{i}.exe"),
                rect: (0, 0, 1280, 720),
                active: i == 0,
            })
            .collect()
    }

    #[test]
    fn swipe_stage_lifecycle_drag_end_and_destroy() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        assert!(begin_or_grab_inner(sample_apps(2), 0, -0.05, true, true, false).is_some());
        update_drag(-0.42);
        let res = end_drag(-0.42, -1.2).expect("commit end");
        assert_eq!(res.0, 1);
        cancel();
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        assert_ne!(raw, 0);
        destroy_swipe_stage();
        unsafe {
            assert!(!IsWindow(HWND(raw as *mut _)).as_bool());
        }
        assert_eq!(ACTIVE_STAGE_HWND.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn swipe_stage_mid_spring_interrupt_preserves_continuity() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        assert!(begin_or_grab_inner(sample_apps(3), 0, -0.1, true, true, false).is_some());
        update_drag(-0.55);
        assert!(end_drag(-0.55, -1.4).is_some());
        // Grab back mid-spring with a new raw offset (0.05) -> must keep spring.pos, not snap!
        assert!(begin_or_grab_inner(sample_apps(3), 0, 0.05, true, true, false).is_some());
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        unsafe {
            let ptr = GetWindowLongPtrW(HWND(raw as *mut _), GWLP_USERDATA) as *const StageState;
            let vis_before = match (*ptr).phase {
                StagePhase::HorizDragging { visual_offset, .. } => visual_offset,
                _ => panic!("expected HorizDragging"),
            };
            assert!(
                (vis_before - (-0.55)).abs() < 0.05,
                "mid-spring grab snapped: {vis_before}"
            );
            // Moving slightly left from grab point advances smoothly further negative
            update_drag(-0.05);
            let vis_after = match (*ptr).phase {
                StagePhase::HorizDragging { visual_offset, .. } => visual_offset,
                _ => panic!("expected HorizDragging"),
            };
            assert!(vis_after < vis_before);
        }
        cancel();
        destroy_swipe_stage();
    }

    #[test]
    fn swipe_stage_watchdog_recovers_from_dropped_lift() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        assert!(begin_or_grab_inner(sample_apps(2), 0, -0.1, true, true, false).is_some());
        update_drag(-0.45);
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
            (*ptr).watchdog_fire(hwnd);
            assert!(matches!((*ptr).phase, StagePhase::HorizAnimating { .. }));
        }
        cancel();
        destroy_swipe_stage();
    }

    #[test]
    fn mission_control_open_select_escape_and_collapse() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        begin_expose_drag_inner(ExposeMode::MissionControl, sample_apps(4), 0, 0.1, &[], false);
        update_expose_drag(0.8);
        assert_eq!(expose_mode(), Some(ExposeMode::MissionControl));
        // Simulate settled open state directly
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
            let rects = compute_expose_layout(&(*ptr).apps, (*ptr).mon_w, (*ptr).mon_h, (*ptr).scale);
            (*ptr).phase = StagePhase::ExposeOpen {
                mode: ExposeMode::MissionControl,
                expose_rects: rects.clone(),
                hovered: None,
                selected: 0,
            };
            assert!(is_expose_open());
            // Escape collapses cleanly (restoring active_idx on top while collapsing)
            stage_wnd_proc(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            assert!(matches!(
                (*ptr).phase,
                StagePhase::ExposeAnimating {
                    open_on_finish: false,
                    activate_idx: Some(0),
                    ..
                }
            ));
            // Re-open and test 3-finger Down collapse drag
            (*ptr).phase = StagePhase::ExposeOpen {
                mode: ExposeMode::MissionControl,
                expose_rects: rects,
                hovered: None,
                selected: 1,
            };
            begin_expose_collapse_drag(0.1);
            update_expose_drag(0.45);
            end_expose_drag(0.45, 1.2);
            assert!(matches!(
                (*ptr).phase,
                StagePhase::ExposeAnimating {
                    open_on_finish: false,
                    ..
                }
            ));
        }
        cancel();
        destroy_swipe_stage();
    }

    #[test]
    fn swipe_stage_warmup_and_destroy() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        warmup();
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        assert_ne!(raw, 0);
        unsafe {
            let ptr = GetWindowLongPtrW(HWND(raw as *mut _), GWLP_USERDATA) as *const StageState;
            assert!(!ptr.is_null());
            assert!(
                (*ptr).d2d_factory.is_some(),
                "warmup should initialize D2D factory"
            );
            assert!((*ptr).wp_data.is_some(), "warmup should cache wallpaper data");
            assert!(!(*ptr).high_res_timer);
        }
        destroy_swipe_stage();
        assert_eq!(ACTIVE_STAGE_HWND.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn swipe_stage_wm_paint_succeeds_and_leaves_window_clean() {
        use windows::Win32::Graphics::Gdi::GetUpdateRect;
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        assert!(begin_or_grab_inner(sample_apps(2), 0, -0.1, true, true, false).is_some());
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let _ = InvalidateRect(hwnd, None, false);
            stage_wnd_proc(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const StageState;
            assert_eq!(
                (*ptr).d2d_fail_count,
                0,
                "D2D EndDraw failed during WM_PAINT"
            );
            let mut rc = RECT::default();
            assert!(
                !GetUpdateRect(hwnd, Some(&mut rc), false).as_bool(),
                "hwnd remained dirty after WM_PAINT"
            );
        }
        cancel();
        destroy_swipe_stage();
    }

    #[test]
    fn swipe_stage_gdi_fallback_clears_dirty_after_d2d_failures() {
        use windows::Win32::Graphics::Gdi::GetUpdateRect;
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        assert!(begin_or_grab_inner(sample_apps(2), 0, -0.1, true, true, false).is_some());
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
            (*ptr).d2d_fail_count = 2;
            let _ = InvalidateRect(hwnd, None, false);
            stage_wnd_proc(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            let mut rc = RECT::default();
            assert!(
                !GetUpdateRect(hwnd, Some(&mut rc), false).as_bool(),
                "GDI fallback must leave hwnd clean"
            );
        }
        cancel();
        destroy_swipe_stage();
    }

    #[test]
    fn swipe_stage_hard_watchdog_force_hides_stuck_animation() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        assert!(begin_or_grab_inner(sample_apps(2), 0, -0.1, true, true, false).is_some());
        let raw = ACTIVE_STAGE_HWND.load(Ordering::SeqCst);
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StageState;
            (*ptr).visible = true;
            STAGE_VISIBLE.store(true, Ordering::Release);
            (*ptr).phase = StagePhase::HorizAnimating {
                spring: Spring1D::new(-0.3, 0.0, -1.0),
                target_idx: 1,
                last_tick: Instant::now(),
            };
            (*ptr).phase_started = Instant::now() - std::time::Duration::from_secs(3);
            enforce_watchdog();
            assert!(matches!((*ptr).phase, StagePhase::Idle));
            assert!(!is_stage_visible());

            (*ptr).visible = true;
            STAGE_VISIBLE.store(true, Ordering::Release);
            (*ptr).phase = StagePhase::Hiding;
            (*ptr).phase_started = Instant::now() - std::time::Duration::from_secs(3);
            enforce_watchdog();
            assert!(matches!((*ptr).phase, StagePhase::Idle));
            assert!(!is_stage_visible());
        }
        destroy_swipe_stage();
    }

    #[test]
    fn swipe_stage_20_cycle_horiz_and_expose_stress() {
        let _g = STAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy_swipe_stage();
        for i in 0..20 {
            if i % 2 == 0 {
                assert!(begin_or_grab_inner(sample_apps(3), i % 3, -0.05, true, true, false).is_some());
                update_drag(-0.4);
                assert!(end_drag(-0.4, -1.0).is_some());
                cancel();
            } else {
                begin_expose_drag_inner(ExposeMode::MissionControl, sample_apps(4), 0, 0.2, &[], false);
                update_expose_drag(0.6);
                end_expose_drag(0.6, 1.0);
                cancel();
            }
        }
        destroy_swipe_stage();
        assert_eq!(ACTIVE_STAGE_HWND.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn expose_z_registration_order_places_bottommost_first_and_active_last() {
        let apps: Vec<StripApp> = [10, 20, 30, 40]
            .into_iter()
            .map(|h| StripApp {
                hwnd: h,
                label: format!("App {h}"),
                exe_name: format!("app{h}.exe"),
                rect: (0, 0, 800, 600),
                active: h == 20,
            })
            .collect();
        // Real desktop Z-order top -> bottom: 20 (active), 40, 10, 30 (bottommost)
        let z_order = vec![20, 40, 10, 30];
        let order = compute_expose_z_registration_order(&apps, &z_order, 1);
        // Registration bottom -> top: 30 (idx 2), 10 (idx 0), 40 (idx 3), active 20 (idx 1)
        assert_eq!(order, vec![2, 0, 3, 1]);
    }
}

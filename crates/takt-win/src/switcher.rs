//! macOS-Spaces-style spatial horizontal app strip, physics (`rubber_band`, `Spring1D`),
//! and exact DWM Thumbnail viewport-clipping math.

use std::collections::HashMap;
use std::path::Path;
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, ERROR_ACCESS_DENIED, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow,
    GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow, ASFW_ANY,
    GWL_EXSTYLE, GW_OWNER, SW_RESTORE, WS_EX_TOOLWINDOW,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveApp {
    pub hwnd: isize,
    pub exe_name: String,
    pub title: String,
    pub rect: (i32, i32, i32, i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripApp {
    pub hwnd: isize,
    pub label: String,
    pub exe_name: String,
    pub rect: (i32, i32, i32, i32),
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchResult {
    pub target_hwnd: isize,
    pub apps: Vec<StripApp>,
    pub active_index: usize,
}

/// Apple `NSScrollView`-style diminishing-returns elastic curve for strip edges.
pub fn rubber_band(over: f32) -> f32 {
    (0.55 * over) / (1.0 + 0.55 * over.abs())
}

/// Converts raw hand-space offset/velocity into visual slide coordinates
/// (negative = current app slides LEFT, revealing next app from RIGHT).
pub fn to_visual(raw: f32, natural_direction: bool) -> f32 {
    if natural_direction {
        raw
    } else {
        -raw
    }
}

/// Decides how many spatial steps (`-2..=+2`) to commit on finger release,
/// combining drag distance and release velocity (flick).
pub fn decide_commit_steps(offset_screens: f32, velocity: f32, natural_direction: bool) -> i32 {
    let vis_off = to_visual(offset_screens, natural_direction);
    let vis_vel = to_visual(velocity, natural_direction);

    let raw = if vis_off.abs() >= 1.32 {
        if vis_off < 0.0 {
            (vis_off.abs() + 0.18).floor() as i32
        } else {
            -((vis_off.abs() + 0.18).floor() as i32)
        }
    } else if vis_off <= -0.32 || (vis_off <= -0.045 && vis_vel <= -0.45) {
        1
    } else if vis_off >= 0.32 || (vis_off >= 0.045 && vis_vel >= 0.45) {
        -1
    } else {
        0
    };
    raw.clamp(-2, 2)
}

/// Resolves target index from `active_idx` and `step_delta` with optional wrap-around.
pub fn resolve_target(len: usize, active_idx: usize, step_delta: i32, wrap: bool) -> usize {
    if len <= 1 {
        return 0;
    }
    if wrap {
        ((active_idx as i32 + step_delta).rem_euclid(len as i32)) as usize
    } else {
        (active_idx as i32 + step_delta).clamp(0, len as i32 - 1) as usize
    }
}

/// Critically-damped spring (`CASpringAnimation` model) preserving release velocity `vel`.
#[derive(Clone, Copy, Debug)]
pub struct Spring1D {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
}

const SPRING_K: f32 = 380.0;

impl Spring1D {
    pub fn new(pos: f32, vel: f32, target: f32) -> Self {
        Self { pos, vel, target }
    }

    /// Creates a critically-damped spring whose initial velocity in the target direction
    /// is bounded so it can **never** overshoot `target` on fast flicks.
    pub fn new_monotonic(pos: f32, vel: f32, target: f32) -> Self {
        let dist = target - pos;
        let clamped_vel = if vel * dist > 0.0 {
            let max_v = 0.92 * SPRING_K.sqrt() * dist.abs();
            vel.abs().min(max_v).copysign(vel)
        } else {
            vel.clamp(-7.0, 7.0)
        };
        Self {
            pos,
            vel: clamped_vel,
            target,
        }
    }

    /// Advances simulation by `dt_sec` (clamped for stability). Returns `true` when settled.
    pub fn step(&mut self, dt_sec: f32) -> bool {
        if !self.pos.is_finite() || !self.vel.is_finite() || !self.target.is_finite() {
            self.pos = if self.target.is_finite() {
                self.target
            } else {
                0.0
            };
            self.vel = 0.0;
            return true;
        }
        let dt_safe = if dt_sec.is_finite() { dt_sec } else { 0.016 };
        let dt = dt_safe.clamp(0.001, 0.032);
        let c: f32 = 2.0 * SPRING_K.sqrt(); // critical damping — crisp glide, zero bounce
        let sub_steps = 2;
        let h = dt / sub_steps as f32;
        for _ in 0..sub_steps {
            let accel = -SPRING_K * (self.pos - self.target) - c * self.vel;
            self.vel += accel * h;
            self.pos += self.vel * h;
        }
        if (self.pos - self.target).abs() < 0.0005 && self.vel.abs() < 0.008 {
            self.pos = self.target;
            self.vel = 0.0;
            true
        } else {
            false
        }
    }
}

/// Computes proportional viewport-clipped `(rc_dest, rc_src)` for `DwmUpdateThumbnailProperties`.
/// Returns `None` if the tile lies completely outside `[0..mon_w, 0..mon_h]`.
pub fn clip_tile_rects(
    tile_x: i32,
    tile_y: i32,
    tile_w: i32,
    tile_h: i32,
    src_w: i32,
    src_h: i32,
    mon_w: i32,
    mon_h: i32,
) -> Option<([i32; 4], [i32; 4])> {
    if tile_w <= 0 || tile_h <= 0 || src_w <= 0 || src_h <= 0 || mon_w <= 0 || mon_h <= 0 {
        return None;
    }
    let dl = tile_x.max(0);
    let dt = tile_y.max(0);
    let dr = (tile_x + tile_w).min(mon_w);
    let db = (tile_y + tile_h).min(mon_h);
    if dr <= dl || db <= dt {
        return None;
    }

    let sx_scale = src_w as f32 / tile_w as f32;
    let sy_scale = src_h as f32 / tile_h as f32;
    let sl = (((dl - tile_x) as f32) * sx_scale).round() as i32;
    let st = (((dt - tile_y) as f32) * sy_scale).round() as i32;
    let sr = (((dr - tile_x) as f32) * sx_scale).round() as i32;
    let sb = (((db - tile_y) as f32) * sy_scale).round() as i32;

    if sr <= sl || sb <= st {
        return None;
    }
    Some(([dl, dt, dr, db], [sl.clamp(0, src_w), st.clamp(0, src_h), sr.clamp(0, src_w), sb.clamp(0, src_h)]))
}

/// Returns the `(offset_x, offset_y)` overhang inside DWM's thumbnail `rcSource`
/// for maximized windows (`IsZoomed == true`), where `GetWindowRect` includes invisible
/// off-screen resize borders (e.g. `(-12, -12, 2892, 1812)` vs `(0, 0, 2880, 1800)`).
pub fn dwm_source_offset(
    is_zoomed: bool,
    win_rect: (i32, i32, i32, i32),
    ext_rect: (i32, i32, i32, i32),
) -> (i32, i32) {
    if is_zoomed {
        ((ext_rect.0 - win_rect.0).max(0), (ext_rect.1 - win_rect.1).max(0))
    } else {
        (0, 0)
    }
}

/// Linearly interpolates between two `(left, top, right, bottom)` rectangles.
pub fn lerp_rect(
    a: (i32, i32, i32, i32),
    b: (i32, i32, i32, i32),
    t: f32,
) -> (i32, i32, i32, i32) {
    let lerp_i = |x: i32, y: i32| -> i32 { (x as f32 + (y - x) as f32 * t).round() as i32 };
    (lerp_i(a.0, b.0), lerp_i(a.1, b.1), lerp_i(a.2, b.2), lerp_i(a.3, b.3))
}

/// Computes an aspect-preserving, centered, non-overlapping Mission Control / App Exposé grid.
/// Reserves `label_h` below each tile for its frosted app pill label.
pub fn compute_expose_layout(
    apps: &[StripApp],
    mon_w: i32,
    mon_h: i32,
    scale: f32,
) -> Vec<(i32, i32, i32, i32)> {
    let n = apps.len();
    if n == 0 || mon_w <= 0 || mon_h <= 0 {
        return Vec::new();
    }
    let s = scale.clamp(0.75, 3.0);
    let pad_x = (56.0 * s).round();
    let pad_top = (64.0 * s).round();
    let pad_bot = (56.0 * s).round();
    let gap = (28.0 * s).round();
    let label_h = (28.0 * s).round();

    let avail_w = (mon_w as f32 - 2.0 * pad_x).max(64.0);
    let avail_h = (mon_h as f32 - pad_top - pad_bot).max(64.0);

    let win_sizes: Vec<(f32, f32)> = apps
        .iter()
        .map(|a| {
            let w = (a.rect.2 - a.rect.0).max(1) as f32;
            let h = (a.rect.3 - a.rect.1).max(1) as f32;
            (w, h)
        })
        .collect();

    let max_scale = if n == 1 { 0.85 } else { 0.92 };
    let target_ratio = avail_w / avail_h;

    let mut best_cols = 1usize;
    let mut best_score = f32::NEG_INFINITY;
    let mut best_ratio_diff = f32::INFINITY;

    for cols in 1..=n {
        let rows = (n + cols - 1) / cols;
        let cell_w = (avail_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32;
        let cell_h = (avail_h - gap * (rows.saturating_sub(1) as f32)) / rows as f32;
        let box_h = cell_h - label_h;
        if cell_w < 32.0 || box_h < 24.0 {
            continue;
        }
        let mut min_area_ratio = f32::INFINITY;
        let mut min_fit = f32::INFINITY;
        for &(ww, wh) in &win_sizes {
            let fit = (cell_w / ww).min(box_h / wh).min(max_scale);
            let area_ratio = fit * ww * fit * wh;
            if fit < min_fit {
                min_fit = fit;
            }
            if area_ratio < min_area_ratio {
                min_area_ratio = area_ratio;
            }
        }
        let score = min_fit * 1000.0 + min_area_ratio.sqrt() * 0.01;
        let ratio_diff = ((cols as f32 / rows as f32) - target_ratio).abs();
        if score > best_score + 0.5 || ((score - best_score).abs() <= 0.5 && ratio_diff < best_ratio_diff) {
            best_score = score;
            best_ratio_diff = ratio_diff;
            best_cols = cols;
        }
    }

    let cols = best_cols;
    let rows = (n + cols - 1) / cols;
    let cell_w = ((avail_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(1.0);
    let cell_h = ((avail_h - gap * (rows.saturating_sub(1) as f32)) / rows as f32).max(1.0);
    let box_h = (cell_h - label_h).max(1.0);

    let total_grid_h = rows as f32 * cell_h + (rows.saturating_sub(1) as f32) * gap;
    let grid_top = pad_top + ((avail_h - total_grid_h) * 0.5).max(0.0);

    let mut out = Vec::with_capacity(n);
    for (idx, &(ww, wh)) in win_sizes.iter().enumerate() {
        let r = idx / cols;
        let c = idx % cols;
        let items_in_row = if r + 1 == rows {
            n - r * cols
        } else {
            cols
        };
        let row_w = items_in_row as f32 * cell_w + (items_in_row.saturating_sub(1) as f32) * gap;
        let row_left = pad_x + ((avail_w - row_w) * 0.5).max(0.0);

        let cx = row_left + c as f32 * (cell_w + gap);
        let cy = grid_top + r as f32 * (cell_h + gap);

        let fit = (cell_w / ww).min(box_h / wh).min(max_scale).max(0.05);
        let tw = (ww * fit).round().max(1.0).min(cell_w).min(mon_w as f32);
        let th = (wh * fit).round().max(1.0).min(box_h).min(mon_h as f32);

        let left = (cx + (cell_w - tw) * 0.5).round() as i32;
        let top = (cy + (box_h - th) * 0.5).round() as i32;
        let right = (left + tw as i32).min(mon_w);
        let bottom = (top + th as i32).min((mon_h as f32 - label_h).round() as i32).max(top + 1);
        out.push((left.max(0), top.max(0), right.max(left.max(0) + 1), bottom));
    }
    out
}

fn friendly_app_name(exe: &str) -> String {
    let low = exe.to_ascii_lowercase();
    match low.as_str() {
        "msedge.exe" => "Edge".to_string(),
        "chrome.exe" => "Chrome".to_string(),
        "firefox.exe" => "Firefox".to_string(),
        "brave.exe" => "Brave".to_string(),
        "browser.exe" => "Yandex".to_string(),
        "antigravity ide.exe" => "Antigravity".to_string(),
        "code.exe" => "VS Code".to_string(),
        "telegram.exe" => "Telegram".to_string(),
        "mattermost.exe" => "Mattermost".to_string(),
        "ktalk.exe" => "Толк".to_string(),
        "obsidian.exe" => "Obsidian".to_string(),
        "windowsterminal.exe" => "Terminal".to_string(),
        "arke.exe" => "Arke".to_string(),
        "explorer.exe" => "Explorer".to_string(),
        "hiddify.exe" => "Hiddify".to_string(),
        "argus-admin.exe" | "argus-launcher.exe" => "Argus".to_string(),
        "winword.exe" => "Word".to_string(),
        "excel.exe" => "Excel".to_string(),
        "notepad.exe" => "Notepad".to_string(),
        "spotify.exe" => "Spotify".to_string(),
        _ => {
            let stem = Path::new(exe)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(exe);
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "App".to_string(),
            }
        }
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

pub fn build_strip_labels(apps: &[LiveApp], active_hwnd: isize) -> Vec<StripApp> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let bases: Vec<String> = apps.iter().map(|a| friendly_app_name(&a.exe_name)).collect();
    for b in &bases {
        *counts.entry(b.clone()).or_insert(0) += 1;
    }

    apps.iter()
        .zip(bases.into_iter())
        .map(|(a, base)| {
            let label = if counts.get(&base).copied().unwrap_or(0) > 1 {
                let short_t = truncate_chars(a.title.trim(), 14);
                if short_t.is_empty() {
                    base
                } else {
                    format!("{base} · {short_t}")
                }
            } else {
                truncate_chars(&base, 18)
            };
            StripApp {
                hwnd: a.hwnd,
                label,
                exe_name: a.exe_name.clone(),
                rect: a.rect,
                active: a.hwnd == active_hwnd,
            }
        })
        .collect()
}

/// Stable left-to-right spatial order of open windows.
#[derive(Debug, Default)]
pub struct SpatialAppStrip {
    order: Vec<isize>,
}

impl SpatialAppStrip {
    pub fn sync(&mut self, live: &[LiveApp], fg_hwnd: isize) {
        let live_set: Vec<isize> = live.iter().map(|a| a.hwnd).collect();
        self.order.retain(|h| live_set.contains(h));

        let anchor_pos = self
            .order
            .iter()
            .position(|&h| h == fg_hwnd)
            .map(|p| p + 1)
            .unwrap_or(self.order.len());
        let mut insert_at = anchor_pos;
        for a in live {
            if !self.order.contains(&a.hwnd) {
                self.order.insert(insert_at, a.hwnd);
                insert_at += 1;
            }
        }
    }

    pub fn snapshot(&mut self, live: &[LiveApp], fg_hwnd: isize) -> Option<(Vec<StripApp>, usize)> {
        self.sync(live, fg_hwnd);
        if self.order.is_empty() {
            return None;
        }
        let active_idx = self.order.iter().position(|&h| h == fg_hwnd).unwrap_or(0);
        let active_hwnd = self.order[active_idx];
        let mut by_hwnd: HashMap<isize, &LiveApp> = HashMap::with_capacity(live.len());
        for a in live {
            by_hwnd.insert(a.hwnd, a);
        }
        let ordered_live: Vec<LiveApp> = self
            .order
            .iter()
            .filter_map(|h| by_hwnd.get(h).copied().cloned())
            .collect();
        Some((build_strip_labels(&ordered_live, active_hwnd), active_idx))
    }

    pub fn step(
        &mut self,
        delta: i32,
        live: &[LiveApp],
        fg_hwnd: isize,
        wrap: bool,
    ) -> Option<SwitchResult> {
        let (mut apps, cur_idx) = self.snapshot(live, fg_hwnd)?;
        let target_idx = resolve_target(apps.len(), cur_idx, delta, wrap);
        let target_hwnd = apps[target_idx].hwnd;
        for (i, a) in apps.iter_mut().enumerate() {
            a.active = i == target_idx;
        }
        Some(SwitchResult {
            target_hwnd,
            apps,
            active_index: target_idx,
        })
    }
}

fn is_ignored_shell(exe: &str, class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
    ) || exe.eq_ignore_ascii_case("takt.exe")
        || exe.eq_ignore_ascii_case("luch.exe")
        || exe.eq_ignore_ascii_case("kadr.exe")
        || exe.eq_ignore_ascii_case("QuickNoteGlass.exe")
        || exe.eq_ignore_ascii_case("smooth.exe")
}

fn is_elevated_pid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        match OpenProcess(PROCESS_QUERY_INFORMATION, false, pid) {
            Ok(hp) => {
                let _ = windows::Win32::Foundation::CloseHandle(hp);
                false
            }
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

fn window_exe_name(hwnd: HWND) -> String {
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return String::new();
        }
        let Ok(hp) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hp,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(hp);
        if ok.is_err() || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

struct EnumCtx {
    include_minimized: bool,
    out: Vec<LiveApp>,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    if !IsWindowVisible(hwnd).as_bool() {
        return true.into();
    }
    if !ctx.include_minimized && IsIconic(hwnd).as_bool() {
        return true.into();
    }
    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return true.into();
    }
    if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
        if !owner.0.is_null() {
            return true.into();
        }
    }
    let mut cloaked: u32 = 0;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut _ as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return true.into();
    }
    let tlen = GetWindowTextLengthW(hwnd);
    if tlen <= 0 {
        return true.into();
    }
    let mut cls_buf = [0u16; 128];
    let clen = GetClassNameW(hwnd, &mut cls_buf);
    let class_name = String::from_utf16_lossy(&cls_buf[..clen as usize]);

    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if is_elevated_pid(pid) {
        // Skip High-IL windows so Medium-IL Takt never strands the user behind UIPI.
        return true.into();
    }

    let exe_name = window_exe_name(hwnd);
    if exe_name.is_empty() || is_ignored_shell(&exe_name, &class_name) {
        return true.into();
    }

    let mut tbuf = vec![0u16; (tlen + 1) as usize];
    let got = GetWindowTextW(hwnd, &mut tbuf);
    let title = String::from_utf16_lossy(&tbuf[..got as usize]);
    if title.trim().is_empty() {
        return true.into();
    }

    let mut rc = RECT::default();
    let got_ext = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rc as *mut _ as *mut _,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok();
    if !got_ext || rc.right <= rc.left || rc.bottom <= rc.top {
        let _ = GetWindowRect(hwnd, &mut rc);
    }
    if rc.right <= rc.left || rc.bottom <= rc.top {
        return true.into();
    }

    ctx.out.push(LiveApp {
        hwnd: hwnd.0 as isize,
        exe_name,
        title,
        rect: (rc.left, rc.top, rc.right, rc.bottom),
    });
    true.into()
}

pub fn enumerate_switchable_apps(include_minimized: bool) -> Vec<LiveApp> {
    let mut ctx = EnumCtx {
        include_minimized,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.out
}

/// Brings `hwnd` to the foreground reliably on Windows 11 (including Chromium/Electron/UWP).
pub fn activate_window_reliably(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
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
        let ok = SetForegroundWindow(hwnd).as_bool();
        if !ok {
            let inp = [INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            }];
            let _ = SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
        }
        let _ = SetFocus(hwnd);
        if attached {
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(hwnd: isize, exe: &str, title: &str) -> LiveApp {
        LiveApp {
            hwnd,
            exe_name: exe.to_string(),
            title: title.to_string(),
            rect: (0, 0, 1920, 1080),
        }
    }

    #[test]
    fn spring_monotonic_never_overshoots_on_fast_flick() {
        for start_pos in [-0.15f32, -0.50, -0.75, -0.95] {
            let mut s = Spring1D::new_monotonic(start_pos, -7.0, -1.0);
            let mut settled = false;
            for _ in 0..240 {
                assert!(
                    s.pos >= -1.0001,
                    "spring overshot for start={start_pos}: pos={}",
                    s.pos
                );
                if s.step(0.008) {
                    settled = true;
                    break;
                }
            }
            assert!(settled, "spring failed to settle for start={start_pos}");
            assert_eq!(s.pos, -1.0);
        }
    }

    #[test]
    fn spatial_order_stays_stable_across_switches() {
        let mut strip = SpatialAppStrip::default();
        let live = vec![
            app(1, "msedge.exe", "Edge"),
            app(2, "Antigravity IDE.exe", "IDE"),
            app(3, "Telegram.exe", "TG"),
        ];
        let r1 = strip.step(1, &live, 1, true).unwrap();
        assert_eq!(r1.target_hwnd, 2);
        let reordered = vec![live[1].clone(), live[0].clone(), live[2].clone()];
        let r2 = strip.step(1, &reordered, 2, true).unwrap();
        assert_eq!(r2.target_hwnd, 3);
        let r3 = strip.step(1, &reordered, 3, true).unwrap();
        assert_eq!(r3.target_hwnd, 1);
        let r4 = strip.step(-1, &reordered, 1, true).unwrap();
        assert_eq!(r4.target_hwnd, 3);
    }

    #[test]
    fn rubber_band_resists_progressively() {
        let small = rubber_band(0.2);
        let large = rubber_band(2.0);
        assert!(small > 0.0 && small < 0.2);
        assert!(large > small && large < 1.0);
        assert!((rubber_band(-0.5) + rubber_band(0.5)).abs() < 1e-6);
    }

    #[test]
    fn decide_commit_uses_distance_and_flick_velocity() {
        // Small peek & release slowly -> snap back
        assert_eq!(decide_commit_steps(-0.15, -0.05, true), 0);
        // Drag past 32% -> commit Next
        assert_eq!(decide_commit_steps(-0.35, 0.0, true), 1);
        // Short quick flick left -> commit Next
        assert_eq!(decide_commit_steps(-0.08, -0.9, true), 1);
        // Short quick flick right -> commit Prev
        assert_eq!(decide_commit_steps(0.08, 0.9, true), -1);
        // Classic direction flips sign
        assert_eq!(decide_commit_steps(-0.35, 0.0, false), -1);
    }

    #[test]
    fn spring_converges_cleanly_with_initial_velocity() {
        let mut s = Spring1D::new(-0.25, -1.8, -1.0);
        let mut settled = false;
        for _ in 0..120 {
            if s.step(0.008) {
                settled = true;
                break;
            }
        }
        assert!(settled);
        assert_eq!(s.pos, -1.0);
        assert_eq!(s.vel, 0.0);
    }

    #[test]
    fn clip_tile_rects_clips_without_squishing() {
        // Fully inside
        let (d, s) = clip_tile_rects(0, 0, 1000, 600, 1000, 600, 1000, 600).unwrap();
        assert_eq!(d, [0, 0, 1000, 600]);
        assert_eq!(s, [0, 0, 1000, 600]);
        // Half off left edge
        let (d, s) = clip_tile_rects(-400, 0, 1000, 600, 1000, 600, 1000, 600).unwrap();
        assert_eq!(d, [0, 0, 600, 600]);
        assert_eq!(s, [400, 0, 1000, 600]);
        // Half off right edge
        let (d, s) = clip_tile_rects(600, 0, 1000, 600, 1000, 600, 1000, 600).unwrap();
        assert_eq!(d, [600, 0, 1000, 600]);
        assert_eq!(s, [0, 0, 400, 600]);
        // Completely off-screen
        assert!(clip_tile_rects(1100, 0, 1000, 600, 1000, 600, 1000, 600).is_none());
    }

    #[test]
    fn decide_commit_steps_clamps_to_two() {
        assert_eq!(decide_commit_steps(-5.0, -7.0, true), 2);
        assert_eq!(decide_commit_steps(5.0, 7.0, true), -2);
        assert_eq!(decide_commit_steps(-5.0, -7.0, false), -2);
        assert_eq!(decide_commit_steps(5.0, 7.0, false), 2);
    }

    #[test]
    fn spring_handles_extreme_velocities_without_nan() {
        for v in [-50.0, -7.0, 0.0, 7.0, 50.0] {
            let mut s = Spring1D::new(-0.3, v, -1.0);
            let mut settled = false;
            for _ in 0..240 {
                assert!(s.pos.is_finite() && s.vel.is_finite());
                if s.step(0.008) {
                    settled = true;
                    break;
                }
            }
            assert!(settled, "spring failed to settle for v={v}");
            assert_eq!(s.pos, -1.0);
        }
    }

    #[test]
    fn expose_layout_is_non_overlapping_and_preserves_aspect() {
        let mk = |hwnd: isize, w: i32, h: i32| StripApp {
            hwnd,
            label: format!("App{hwnd}"),
            exe_name: format!("app{hwnd}.exe"),
            rect: (0, 0, w, h),
            active: hwnd == 1,
        };
        let apps = vec![
            mk(1, 2880, 1800),
            mk(2, 1600, 1000),
            mk(3, 900, 1400),
            mk(4, 1920, 1080),
            mk(5, 1440, 900),
        ];
        let rects = compute_expose_layout(&apps, 2880, 1800, 2.0);
        assert_eq!(rects.len(), apps.len());
        for (i, &(l, t, r, b)) in rects.iter().enumerate() {
            assert!(l >= 0 && t >= 0 && r <= 2880 && b <= 1800);
            assert!(r > l && b > t);
            let orig_aspect = (apps[i].rect.2 - apps[i].rect.0) as f32
                / (apps[i].rect.3 - apps[i].rect.1) as f32;
            let got_aspect = (r - l) as f32 / (b - t) as f32;
            assert!(
                (orig_aspect - got_aspect).abs() < 0.05,
                "aspect drift for app {i}: {orig_aspect} vs {got_aspect}"
            );
            for (j, &(l2, t2, r2, b2)) in rects.iter().enumerate() {
                if i == j {
                    continue;
                }
                let overlaps = l < r2 && r > l2 && t < b2 && b > t2;
                assert!(!overlaps, "rects {i} and {j} overlap");
            }
        }
        // Single window stays centered and valid
        let single = compute_expose_layout(&[mk(1, 1920, 1080)], 2880, 1800, 2.0);
        assert_eq!(single.len(), 1);
        assert!(single[0].0 > 0 && single[0].2 < 2880);
    }

    #[test]
    fn dwm_source_offset_compensates_maximized_overhang_only() {
        // Maximized window with 12 px invisible resize borders on Win11 @ 175% DPI
        assert_eq!(
            dwm_source_offset(true, (-12, -12, 2892, 1812), (0, 0, 2880, 1800)),
            (12, 12)
        );
        // Borderless fullscreen / maximized with zero overhang
        assert_eq!(
            dwm_source_offset(true, (0, 0, 2880, 1800), (0, 0, 2880, 1800)),
            (0, 0)
        );
        // Floating window: DWM rcSource origin already matches DWMWA_EXTENDED_FRAME_BOUNDS
        assert_eq!(
            dwm_source_offset(false, (208, 220, 2220, 1585), (218, 220, 2210, 1575)),
            (0, 0)
        );
    }

    #[test]
    fn lerp_rect_interpolates_endpoints() {
        let a = (0, 0, 1000, 500);
        let b = (100, 200, 500, 400);
        assert_eq!(lerp_rect(a, b, 0.0), a);
        assert_eq!(lerp_rect(a, b, 1.0), b);
        assert_eq!(lerp_rect(a, b, 0.5), (50, 100, 750, 450));
    }

    #[test]
    fn spatial_strip_survives_20_cycle_churn() {
        let mut strip = SpatialAppStrip::default();
        for cycle in 0..20 {
            let mut live = vec![
                app(1, "msedge.exe", "Edge"),
                app(2, "code.exe", "Code"),
                app(3, "telegram.exe", "TG"),
            ];
            if cycle % 2 == 0 {
                live.push(app(10 + cycle, "obsidian.exe", "Obs"));
            }
            let fg = live[cycle as usize % live.len()].hwnd;
            let res = strip.step(if cycle % 3 == 0 { -1 } else { 1 }, &live, fg, true).unwrap();
            assert!(live.iter().any(|a| a.hwnd == res.target_hwnd));
        }
    }
}

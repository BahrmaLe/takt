//! Reusable frosted Obsidian glass `Tote` shelf (top-right hot corner or `Alt+Shift+T`):
//! - Solid dark background brush + synchronous first-frame D2D render (`BeginPaint`/`EndPaint`)
//!   with zero `WS_EX_LAYERED` redirection conflict and zero startup warmup allocation.
//! - Never steals focus (`WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE => MA_NOACTIVATE`).
//! - In-memory WIC thumbnail cache (up to 32 entries) with async background decoding
//!   and size guards (skips huge GIFs / oversized images) for instant, jank-free opening.
//! - Smart shallow scanning (`Kadr\YYYY-MM\*` + top-level `Downloads\*`) and cached
//!   Direct2D brushes / UTF-16 labels / GPU bitmaps for zero per-frame allocations.
//! - Native Windows Shell OLE `DoDragDrop` (`CF_HDROP`), click-to-copy, RMB reveal in Arke,
//!   clickable `×` close button, and instant outside-click / scroll / `Esc` dismissal.

use crate::log::log_line;
use crate::sound::{self, SoundCue};
use crate::toast::show_toast_at;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use takt_core::expand_env_vars;
use takt_win::open_folder_in_arke;
use windows::core::{implement, w, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, BOOL, COLORREF, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
    HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    UpdateWindow, ValidateRect, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapDecoder, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeLinear, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDataObject, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, IShellFolder, SHBindToParent, DROPFILES};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, IsWindowVisible,
    LoadCursorW, PostMessageW, RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE,
    SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SYSKEYDOWN,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TOTE_CLASS: PCWSTR = w!("TaktToteClass");
const WM_TOTE_THUMBS_READY: u32 = WM_APP + 0x41;
const CF_HDROP_ID: u32 = 15;
const THUMB_W: u32 = 52;
const THUMB_H: u32 = 36;
const DRAG_THRESHOLD_PX: i32 = 6;
const THUMB_CACHE_CAP: usize = 32;
const MAX_STATIC_WIC_BYTES: u64 = 16 * 1024 * 1024;
const GIF_INITIAL_READ_BYTES: usize = 1024 * 1024;
const MAX_GIF_FRAME0_BYTES: usize = 4 * 1024 * 1024;

static ACTIVE_TOTE_HWND: AtomicIsize = AtomicIsize::new(0);
static TOTE_VISIBLE: AtomicBool = AtomicBool::new(false);
static TOTE_DRAGGING: AtomicBool = AtomicBool::new(false);
static TOTE_GENERATION: AtomicU64 = AtomicU64::new(0);
static TOTE_RECT_L: AtomicI32 = AtomicI32::new(0);
static TOTE_RECT_T: AtomicI32 = AtomicI32::new(0);
static TOTE_RECT_R: AtomicI32 = AtomicI32::new(0);
static TOTE_RECT_B: AtomicI32 = AtomicI32::new(0);

static THUMB_CACHE: OnceLock<Mutex<HashMap<(PathBuf, u64), Option<Vec<u8>>>>> = OnceLock::new();
static PENDING_THUMBS: OnceLock<Mutex<Option<(u64, Vec<Option<Vec<u8>>>)>>> = OnceLock::new();

fn thumb_cache() -> &'static Mutex<HashMap<(PathBuf, u64), Option<Vec<u8>>>> {
    THUMB_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_thumbs() -> &'static Mutex<Option<(u64, Vec<Option<Vec<u8>>>)>> {
    PENDING_THUMBS.get_or_init(|| Mutex::new(None))
}

#[derive(Clone, Debug)]
pub struct ToteEntry {
    pub path: PathBuf,
    pub name: String,
    pub ext: String,
    pub modified_secs: u64,
    pub size_bytes: u64,
    pub is_image: bool,
}

#[implement(IDropSource)]
struct ToteDropSource;

impl IDropSource_Impl for ToteDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            DRAGDROP_S_DROP
        } else {
            HRESULT(0)
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_skipped_ext(ext: &str) -> bool {
    matches!(
        ext,
        "tmp" | "crdownload" | "part" | "download" | "ini" | "lnk" | "db" | "desktop"
    )
}

fn is_image_ext(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif")
}

fn should_decode_wic_thumb(entry: &ToteEntry) -> bool {
    if !entry.is_image || entry.size_bytes == 0 {
        return false;
    }
    // GIFs only read Frame 0 (bounded by MAX_GIF_FRAME0_BYTES), so even 600+ MB GIFs decode fast.
    if entry.ext == "gif" {
        return true;
    }
    entry.size_bytes <= MAX_STATIC_WIC_BYTES
}

/// Slices a valid single-frame GIF containing only the header, GCT, preceding extensions,
/// Frame 0 descriptor + LZW data, and a trailing GIF terminator (`0x3B`).
fn slice_gif_first_frame(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 13 {
        return None;
    }
    let sig = &data[..6];
    if sig != b"GIF89a" && sig != b"GIF87a" {
        return None;
    }
    let packed = data[10];
    let gct = if (packed & 0x80) != 0 {
        3usize * (1usize << ((packed & 0x07) + 1))
    } else {
        0
    };
    let mut pos = 13usize.checked_add(gct)?;
    if pos > data.len() {
        return None;
    }

    while pos < data.len() {
        let intro = data[pos];
        pos += 1;
        match intro {
            0x21 => {
                // Extension block: skip label + data sub-blocks.
                if pos >= data.len() {
                    return None;
                }
                pos += 1;
                loop {
                    if pos >= data.len() {
                        return None;
                    }
                    let sz = data[pos] as usize;
                    pos += 1;
                    if sz == 0 {
                        break;
                    }
                    pos = pos.checked_add(sz)?;
                    if pos > data.len() {
                        return None;
                    }
                }
            }
            0x2C => {
                // Image Descriptor (9 bytes after introducer) + optional LCT + LZW min code size.
                if pos.checked_add(9)? > data.len() {
                    return None;
                }
                let ipacked = data[pos + 8];
                let lct = if (ipacked & 0x80) != 0 {
                    3usize * (1usize << ((ipacked & 0x07) + 1))
                } else {
                    0
                };
                pos = pos.checked_add(9 + lct + 1)?;
                if pos > data.len() {
                    return None;
                }
                loop {
                    if pos >= data.len() {
                        return None;
                    }
                    let sz = data[pos] as usize;
                    pos += 1;
                    if sz == 0 {
                        break;
                    }
                    pos = pos.checked_add(sz)?;
                    if pos > data.len() {
                        return None;
                    }
                }
                let mut out = Vec::with_capacity(pos + 1);
                out.extend_from_slice(&data[..pos]);
                out.push(0x3B);
                return Some(out);
            }
            _ => return None,
        }
    }
    None
}

fn read_gif_first_frame(path: &Path) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(GIF_INITIAL_READ_BYTES.min(MAX_GIF_FRAME0_BYTES));
    let mut first = file.by_ref().take(GIF_INITIAL_READ_BYTES as u64);
    let n1 = first.read_to_end(&mut buf).ok()?;
    if let Some(frame0) = slice_gif_first_frame(&buf) {
        return Some(frame0);
    }
    if n1 < GIF_INITIAL_READ_BYTES || buf.len() >= MAX_GIF_FRAME0_BYTES {
        return None;
    }
    let remaining = (MAX_GIF_FRAME0_BYTES - buf.len()) as u64;
    let mut rest = file.take(remaining);
    let _ = rest.read_to_end(&mut buf).ok()?;
    slice_gif_first_frame(&buf)
}

fn is_date_folder_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 4 && bytes[..4].iter().all(|b| b.is_ascii_digit())
}

fn should_recurse_subdir(parent: &Path, child_name: &str, depth: u8) -> bool {
    if depth > 0 {
        return false;
    }
    let parent_low = parent
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(parent_low.as_str(), "kadr" | "screenshots" | "pictures") {
        return true;
    }
    is_date_folder_name(child_name)
}

fn collect_dir_recursive(dir: &Path, depth: u8, out: &mut Vec<ToteEntry>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if should_recurse_subdir(dir, &name, depth) {
                collect_dir_recursive(&entry.path(), depth + 1, out);
            }
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if is_skipped_ext(&ext) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() == 0 {
            continue;
        }
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let is_image = is_image_ext(&ext);
        out.push(ToteEntry {
            path,
            name,
            ext,
            modified_secs,
            size_bytes: meta.len(),
            is_image,
        });
    }
}

/// Scans `dirs` (shallowly recursing into screenshot archives and `YYYY*` folders), newest first.
pub fn scan_recent_files(dirs: &[PathBuf], limit: usize) -> Vec<ToteEntry> {
    let mut entries = Vec::new();
    for dir in dirs {
        if dir.is_dir() {
            collect_dir_recursive(dir, 0, &mut entries);
        }
    }
    entries.sort_by(|a, b| b.modified_secs.cmp(&a.modified_secs));
    entries.truncate(limit);
    entries
}

fn format_age(modified_secs: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(modified_secs);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn lookup_cached_thumb(entry: &ToteEntry) -> Option<Option<Vec<u8>>> {
    if !should_decode_wic_thumb(entry) {
        return Some(None);
    }
    let key = (entry.path.clone(), entry.modified_secs);
    thumb_cache().lock().ok().and_then(|g| g.get(&key).cloned())
}

fn decode_wic_frame0(factory: &IWICImagingFactory, decoder: &IWICBitmapDecoder) -> Option<Vec<u8>> {
    unsafe {
        let frame = decoder.GetFrame(0).ok()?;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, THUMB_W, THUMB_H, WICBitmapInterpolationModeLinear)
            .ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let mut buf = vec![0u8; (THUMB_W * THUMB_H * 4) as usize];
        conv.CopyPixels(std::ptr::null(), THUMB_W * 4, &mut buf).ok()?;
        Some(buf)
    }
}

fn load_wic_thumb_for_entry(factory: &IWICImagingFactory, entry: &ToteEntry) -> Option<Vec<u8>> {
    if entry.ext == "gif" {
        // Keep `frame0` alive until `decoder` and `stream` are dropped!
        let frame0 = read_gif_first_frame(&entry.path)?;
        let res = unsafe {
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(&frame0).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let pixels = decode_wic_frame0(factory, &decoder);
            drop(decoder);
            drop(stream);
            pixels
        };
        drop(frame0);
        return res;
    }

    let wpath = wide_null(&entry.path.to_string_lossy());
    unsafe {
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wpath.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        decode_wic_frame0(factory, &decoder)
    }
}

fn spawn_thumb_decoder(hwnd_raw: isize, gen: u64, entries: Vec<ToteEntry>, mut initial: Vec<Option<Vec<u8>>>) {
    let missing_indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(i, e)| should_decode_wic_thumb(e) && initial.get(*i).is_none_or(|v| v.is_none()))
        .filter(|(_, e)| {
            let key = (e.path.clone(), e.modified_secs);
            thumb_cache().lock().ok().is_none_or(|g| !g.contains_key(&key))
        })
        .map(|(i, _)| i)
        .collect();
    if missing_indices.is_empty() {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("takt-tote-thumbs".to_string())
        .spawn(move || unsafe {
            let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let need_uninit = com_hr.is_ok();
            let factory: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            if let Some(factory) = factory {
                for idx in missing_indices {
                    if TOTE_GENERATION.load(Ordering::Acquire) != gen {
                        break;
                    }
                    let entry = &entries[idx];
                    let decoded = load_wic_thumb_for_entry(&factory, entry);
                    if let Ok(mut cache) = thumb_cache().lock() {
                        if cache.len() >= THUMB_CACHE_CAP {
                            cache.clear();
                        }
                        cache.insert((entry.path.clone(), entry.modified_secs), decoded.clone());
                    }
                    if idx < initial.len() {
                        initial[idx] = decoded;
                    }
                }
            }
            if need_uninit {
                CoUninitialize();
            }
            if TOTE_GENERATION.load(Ordering::Acquire) == gen {
                if let Ok(mut slot) = pending_thumbs().lock() {
                    *slot = Some((gen, initial));
                }
                let hwnd = HWND(hwnd_raw as *mut _);
                let _ = PostMessageW(hwnd, WM_TOTE_THUMBS_READY, WPARAM(gen as usize), LPARAM(0));
            }
        });
}

fn copy_file_hdrop(path: &Path) -> bool {
    let mut wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    wide.push(0); // end of path
    wide.push(0); // double NUL terminator
    let hdr_sz = size_of::<DROPFILES>();
    let total = hdr_sz + wide.len() * size_of::<u16>();

    unsafe {
        let Ok(hmem): Result<HGLOBAL, _> = GlobalAlloc(GMEM_MOVEABLE, total) else {
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return false;
        }
        let df = DROPFILES {
            pFiles: hdr_sz as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: false.into(),
            fWide: true.into(),
        };
        std::ptr::copy_nonoverlapping(&df as *const _ as *const u8, ptr, hdr_sz);
        std::ptr::copy_nonoverlapping(
            wide.as_ptr() as *const u8,
            ptr.add(hdr_sz),
            wide.len() * size_of::<u16>(),
        );
        let _ = GlobalUnlock(hmem);

        if OpenClipboard(HWND(std::ptr::null_mut())).is_err() {
            let _ = GlobalFree(hmem);
            return false;
        }
        let _ = EmptyClipboard();
        let res = SetClipboardData(CF_HDROP_ID, HANDLE(hmem.0));
        let _ = CloseClipboard();
        if res.is_err() {
            let _ = GlobalFree(hmem);
            return false;
        }
        true
    }
}

fn perform_shell_drag(path: &Path) -> bool {
    let wpath = wide_null(&path.to_string_lossy());
    unsafe {
        let pidl = ILCreateFromPathW(PCWSTR(wpath.as_ptr()));
        if pidl.is_null() {
            return false;
        }
        let mut child_ptr: *mut ITEMIDLIST = std::ptr::null_mut();
        let folder: Result<IShellFolder, _> = SHBindToParent(pidl, Some(&mut child_ptr));
        let Ok(folder) = folder else {
            ILFree(Some(pidl));
            return false;
        };
        let children = [child_ptr as *const ITEMIDLIST];
        let data_obj: Result<IDataObject, _> =
            folder.GetUIObjectOf(HWND(std::ptr::null_mut()), &children, None);
        let dropped = if let Ok(data_obj) = data_obj {
            let src: IDropSource = ToteDropSource.into();
            let mut effect = DROPEFFECT(0);
            let hr = DoDragDrop(
                &data_obj,
                &src,
                DROPEFFECT_COPY | DROPEFFECT_LINK,
                &mut effect,
            );
            hr == DRAGDROP_S_DROP && effect.0 != 0
        } else {
            false
        };
        ILFree(Some(pidl));
        dropped
    }
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn ext_pill_color(ext: &str) -> (D2D1_COLOR_F, D2D1_COLOR_F) {
    match ext {
        "gif" | "mp4" | "mkv" | "webm" | "mov" => {
            (color(167, 139, 250, 0.20), color(196, 181, 253, 1.0))
        }
        "pdf" => (color(229, 128, 128, 0.20), color(240, 158, 158, 1.0)),
        "zip" | "7z" | "rar" => (color(224, 168, 84, 0.20), color(235, 191, 120, 1.0)),
        "md" | "txt" | "json" | "toml" => (color(92, 201, 161, 0.20), color(126, 217, 183, 1.0)),
        _ => (color(96, 165, 250, 0.16), color(147, 197, 253, 1.0)),
    }
}

struct CachedRow {
    name_w: Vec<u16>,
    meta_w: Vec<u16>,
    ext_w: Vec<u16>,
}

struct ToteBrushes {
    text_main: ID2D1SolidColorBrush,
    text_muted: ID2D1SolidColorBrush,
    hover_bg: ID2D1SolidColorBrush,
    divider: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    gif_badge_bg: ID2D1SolidColorBrush,
    gif_badge_fg: ID2D1SolidColorBrush,
}

struct ToteState {
    entries: Vec<ToteEntry>,
    cached_rows: Vec<CachedRow>,
    header_w: Vec<u16>,
    count_w: Vec<u16>,
    empty_w: Vec<u16>,
    footer_w: Vec<u16>,
    gif_w: Vec<u16>,
    raw_thumbs: Vec<Option<Vec<u8>>>,
    bitmaps: Vec<Option<ID2D1Bitmap>>,
    bitmap_keys: Vec<Option<(PathBuf, u64)>>,
    bitmaps_dirty: bool,
    win_e_target: String,
    toast_pos: String,
    scale: f32,
    win_w: i32,
    win_h: i32,
    selected: Option<usize>,
    close_hover: bool,
    press_idx: Option<usize>,
    press_pt: (i32, i32),
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    title_fmt: Option<IDWriteTextFormat>,
    count_fmt: Option<IDWriteTextFormat>,
    item_fmt: Option<IDWriteTextFormat>,
    sub_fmt: Option<IDWriteTextFormat>,
    pill_fmt: Option<IDWriteTextFormat>,
    gif_badge_fmt: Option<IDWriteTextFormat>,
    footer_fmt: Option<IDWriteTextFormat>,
    fmt_scale: f32,
    rt: Option<ID2D1HwndRenderTarget>,
    brushes: Option<ToteBrushes>,
    rt_size: (u32, u32),
    d2d_fail_count: u8,
}

fn build_cached_rows(entries: &[ToteEntry]) -> Vec<CachedRow> {
    entries
        .iter()
        .map(|entry| {
            let label = if entry.ext.is_empty() {
                "FILE".to_string()
            } else {
                entry.ext.to_ascii_uppercase().chars().take(4).collect()
            };
            let meta = format!(
                "{} \u{00B7} {}",
                format_size(entry.size_bytes),
                format_age(entry.modified_secs)
            );
            CachedRow {
                name_w: entry.name.encode_utf16().collect(),
                meta_w: meta.encode_utf16().collect(),
                ext_w: label.encode_utf16().collect(),
            }
        })
        .collect()
}

impl ToteState {
    fn close_btn_rect(&self) -> (f32, f32, f32, f32) {
        let s = self.scale;
        let w = self.win_w as f32;
        (w - 34.0 * s, 6.0 * s, w - 10.0 * s, 30.0 * s)
    }

    fn hit_close_btn(&self, px: i32, py: i32) -> bool {
        let (x0, y0, x1, y1) = self.close_btn_rect();
        let fx = px as f32;
        let fy = py as f32;
        fx >= x0 && fx <= x1 && fy >= y0 && fy <= y1
    }

    fn row_y(&self, idx: usize) -> (f32, f32) {
        let s = self.scale;
        let top = 40.0 * s + idx as f32 * 52.0 * s;
        (top, top + 48.0 * s)
    }

    fn hit_test(&self, py: i32) -> Option<usize> {
        let pf = py as f32;
        for i in 0..self.entries.len() {
            let (y0, y1) = self.row_y(i);
            if pf >= y0 && pf <= y1 {
                return Some(i);
            }
        }
        None
    }

    fn ensure_formats(&mut self, scale: f32) {
        if self.title_fmt.is_some() && (self.fmt_scale - scale).abs() < 0.01 {
            return;
        }
        unsafe {
            let dw = &self.dwrite;
            let title_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 12.8 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = title_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }

            let count_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 10.0 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = count_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }

            let item_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 11.8 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = item_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }

            let sub_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 10.0 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = sub_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }

            let pill_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 9.5 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = pill_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }

            let gif_badge_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 7.6 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = gif_badge_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }

            let footer_fmt = dw
                .CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 9.6 * scale, w!("en-US"))
                .ok();
            if let Some(ref f) = footer_fmt {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }

            self.title_fmt = title_fmt;
            self.count_fmt = count_fmt;
            self.item_fmt = item_fmt;
            self.sub_fmt = sub_fmt;
            self.pill_fmt = pill_fmt;
            self.gif_badge_fmt = gif_badge_fmt;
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
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { self.factory.CreateHwndRenderTarget(&rp, &hp).ok()? };
        let brushes = unsafe {
            match (
                rt.CreateSolidColorBrush(&color(222, 228, 238, 1.0), None),
                rt.CreateSolidColorBrush(&color(144, 153, 171, 1.0), None),
                rt.CreateSolidColorBrush(&color(39, 44, 54, 1.0), None),
                rt.CreateSolidColorBrush(&color(255, 255, 255, 0.06), None),
                rt.CreateSolidColorBrush(&color(122, 162, 247, 1.0), None),
                rt.CreateSolidColorBrush(&color(18, 20, 26, 0.84), None),
                rt.CreateSolidColorBrush(&color(196, 181, 253, 1.0), None),
            ) {
                (
                    Ok(text_main),
                    Ok(text_muted),
                    Ok(hover_bg),
                    Ok(divider),
                    Ok(accent),
                    Ok(gif_badge_bg),
                    Ok(gif_badge_fg),
                ) => Some(ToteBrushes {
                    text_main,
                    text_muted,
                    hover_bg,
                    divider,
                    accent,
                    gif_badge_bg,
                    gif_badge_fg,
                }),
                _ => None,
            }
        };
        self.rt = Some(rt.clone());
        self.brushes = brushes;
        self.rt_size = want;
        self.bitmap_keys.clear();
        self.bitmaps.clear();
        self.bitmaps_dirty = true;
        Some(rt)
    }

    fn rebuild_bitmaps(&mut self, rt: &ID2D1HwndRenderTarget) {
        if !self.bitmaps_dirty {
            return;
        }
        let bprops = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let mut prev_map: HashMap<(PathBuf, u64), ID2D1Bitmap> = HashMap::new();
        for (k_opt, b_opt) in self.bitmap_keys.drain(..).zip(self.bitmaps.drain(..)) {
            if let (Some(k), Some(b)) = (k_opt, b_opt) {
                prev_map.insert(k, b);
            }
        }
        let mut next_bitmaps = Vec::with_capacity(self.entries.len());
        let mut next_keys = Vec::with_capacity(self.entries.len());
        for (i, entry) in self.entries.iter().enumerate() {
            let key = (entry.path.clone(), entry.modified_secs);
            if let Some(Some(bgra)) = self.raw_thumbs.get(i) {
                if let Some(existing) = prev_map.remove(&key) {
                    next_bitmaps.push(Some(existing));
                    next_keys.push(Some(key));
                    continue;
                }
                let created = unsafe {
                    rt.CreateBitmap(
                        D2D_SIZE_U {
                            width: THUMB_W,
                            height: THUMB_H,
                        },
                        Some(bgra.as_ptr() as *const _),
                        THUMB_W * 4,
                        &bprops,
                    )
                    .ok()
                };
                next_keys.push(created.as_ref().map(|_| key));
                next_bitmaps.push(created);
            } else {
                next_bitmaps.push(None);
                next_keys.push(None);
            }
        }
        self.bitmaps = next_bitmaps;
        self.bitmap_keys = next_keys;
        self.bitmaps_dirty = false;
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
        self.rebuild_bitmaps(&rt);
        let (
            Some(title_fmt),
            Some(count_fmt),
            Some(item_fmt),
            Some(sub_fmt),
            Some(pill_fmt),
            Some(footer_fmt),
            Some(brushes),
        ) = (
            self.title_fmt.as_ref(),
            self.count_fmt.as_ref(),
            self.item_fmt.as_ref(),
            self.sub_fmt.as_ref(),
            self.pill_fmt.as_ref(),
            self.footer_fmt.as_ref(),
            self.brushes.as_ref(),
        )
        else {
            return;
        };

        let s = self.scale;
        let w = self.win_w as f32;
        let h = self.win_h as f32;
        let pad = 12.0 * s;
        let (cx0, cy0, cx1, cy1) = self.close_btn_rect();
        let tm = &brushes.text_main;
        let tmut = &brushes.text_muted;
        let hov = &brushes.hover_bg;
        let div = &brushes.divider;
        let accent = &brushes.accent;

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(24, 27, 33, 1.0)));

            rt.DrawText(
                &self.header_w,
                title_fmt,
                &D2D_RECT_F {
                    left: 14.0 * s,
                    top: 0.0,
                    right: w * 0.60,
                    bottom: 36.0 * s,
                },
                tm,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            rt.DrawText(
                &self.count_w,
                count_fmt,
                &D2D_RECT_F {
                    left: w * 0.55,
                    top: 0.0,
                    right: cx0 - 6.0 * s,
                    bottom: 36.0 * s,
                },
                tmut,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            // Clickable × close button
            if self.close_hover {
                let crr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx0,
                        top: cy0,
                        right: cx1,
                        bottom: cy1,
                    },
                    radiusX: 6.0 * s,
                    radiusY: 6.0 * s,
                };
                rt.FillRoundedRectangle(&crr, hov);
            }
            let mid_x = (cx0 + cx1) * 0.5;
            let mid_y = (cy0 + cy1) * 0.5;
            let cr = 4.2 * s;
            let x_brush = if self.close_hover { tm } else { tmut };
            rt.DrawLine(
                D2D_POINT_2F { x: mid_x - cr, y: mid_y - cr },
                D2D_POINT_2F { x: mid_x + cr, y: mid_y + cr },
                x_brush,
                1.5 * s,
                None,
            );
            rt.DrawLine(
                D2D_POINT_2F { x: mid_x + cr, y: mid_y - cr },
                D2D_POINT_2F { x: mid_x - cr, y: mid_y + cr },
                x_brush,
                1.5 * s,
                None,
            );

            rt.FillRectangle(
                &D2D_RECT_F {
                    left: pad,
                    top: 35.0 * s,
                    right: w - pad,
                    bottom: 35.0 * s + 1.0,
                },
                div,
            );

            if self.entries.is_empty() {
                rt.DrawText(
                    &self.empty_w,
                    item_fmt,
                    &D2D_RECT_F {
                        left: pad,
                        top: 40.0 * s,
                        right: w - pad,
                        bottom: h - 30.0 * s,
                    },
                    tmut,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            for (i, entry) in self.entries.iter().enumerate() {
                let (y0, y1) = self.row_y(i);
                if self.selected == Some(i) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: 8.0 * s,
                            top: y0,
                            right: w - 8.0 * s,
                            bottom: y1,
                        },
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    };
                    rt.FillRoundedRectangle(&rr, hov);
                    let rail = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: 10.0 * s,
                            top: y0 + 10.0 * s,
                            right: 12.5 * s,
                            bottom: y1 - 10.0 * s,
                        },
                        radiusX: 1.2 * s,
                        radiusY: 1.2 * s,
                    };
                    rt.FillRoundedRectangle(&rail, accent);
                }

                let th_rect = D2D_RECT_F {
                    left: 18.0 * s,
                    top: y0 + 6.0 * s,
                    right: (18.0 + THUMB_W as f32) * s,
                    bottom: y0 + (6.0 + THUMB_H as f32) * s,
                };
                if let Some(Some(bmp)) = self.bitmaps.get(i) {
                    rt.DrawBitmap(
                        bmp,
                        Some(&th_rect),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                    if entry.ext == "gif" {
                        if let Some(ref gfmt) = self.gif_badge_fmt {
                            let b_rect = D2D_RECT_F {
                                left: th_rect.right - 23.0 * s,
                                top: th_rect.bottom - 13.0 * s,
                                right: th_rect.right - 2.0 * s,
                                bottom: th_rect.bottom - 2.0 * s,
                            };
                            let brr = D2D1_ROUNDED_RECT {
                                rect: b_rect,
                                radiusX: 3.0 * s,
                                radiusY: 3.0 * s,
                            };
                            rt.FillRoundedRectangle(&brr, &brushes.gif_badge_bg);
                            rt.DrawText(
                                &self.gif_w,
                                gfmt,
                                &b_rect,
                                &brushes.gif_badge_fg,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    }
                } else {
                    let (pf_c, pt_c) = ext_pill_color(&entry.ext);
                    if let (Ok(pb), Ok(pt)) = (
                        rt.CreateSolidColorBrush(&pf_c, None),
                        rt.CreateSolidColorBrush(&pt_c, None),
                    ) {
                        let prr = D2D1_ROUNDED_RECT {
                            rect: th_rect,
                            radiusX: 6.0 * s,
                            radiusY: 6.0 * s,
                        };
                        rt.FillRoundedRectangle(&prr, &pb);
                        if let Some(row) = self.cached_rows.get(i) {
                            rt.DrawText(
                                &row.ext_w,
                                pill_fmt,
                                &th_rect,
                                &pt,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    }
                }

                if let Some(row) = self.cached_rows.get(i) {
                    let tx_l = (18.0 + THUMB_W as f32 + 12.0) * s;
                    rt.DrawText(
                        &row.name_w,
                        item_fmt,
                        &D2D_RECT_F {
                            left: tx_l,
                            top: y0 + 5.0 * s,
                            right: w - 16.0 * s,
                            bottom: y0 + 25.0 * s,
                        },
                        tm,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                    rt.DrawText(
                        &row.meta_w,
                        sub_fmt,
                        &D2D_RECT_F {
                            left: tx_l,
                            top: y0 + 25.0 * s,
                            right: w - 16.0 * s,
                            bottom: y1 - 4.0 * s,
                        },
                        tmut,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }

            let fy = h - 26.0 * s;
            rt.FillRectangle(
                &D2D_RECT_F {
                    left: pad,
                    top: fy,
                    right: w - pad,
                    bottom: fy + 1.0,
                },
                div,
            );
            rt.DrawText(
                &self.footer_w,
                footer_fmt,
                &D2D_RECT_F {
                    left: pad,
                    top: fy,
                    right: w - pad,
                    bottom: h,
                },
                tmut,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            if let Err(e) = rt.EndDraw(None, None) {
                self.d2d_fail_count = self.d2d_fail_count.saturating_add(1);
                log_line(&format!(
                    "tote: EndDraw failed (#{}): {e:?}",
                    self.d2d_fail_count
                ));
                self.rt = None;
                self.brushes = None;
                self.rt_size = (0, 0);
                self.bitmaps.clear();
                self.bitmap_keys.clear();
                self.bitmaps_dirty = true;
            } else {
                self.d2d_fail_count = 0;
            }
        }
    }
}

fn hide_window(hwnd: HWND) {
    TOTE_VISIBLE.store(false, Ordering::Release);
    TOTE_DRAGGING.store(false, Ordering::Release);
    unsafe {
        let _ = ReleaseCapture();
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe extern "system" fn tote_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToteState;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TOTE_THUMBS_READY => {
            if !ptr.is_null() {
                let gen = wparam.0 as u64;
                if gen == TOTE_GENERATION.load(Ordering::Acquire) {
                    let ready = pending_thumbs()
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    if let Some((g, thumbs)) = ready {
                        let st = &mut *ptr;
                        if g == gen && thumbs.len() == st.entries.len() {
                            st.raw_thumbs = thumbs;
                            st.bitmaps_dirty = true;
                            if IsWindowVisible(hwnd).as_bool() {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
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
        WM_LBUTTONDOWN => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if st.hit_close_btn(x, y) {
                    hide_window(hwnd);
                    return LRESULT(0);
                }
                let pi = st.hit_test(y);
                st.press_idx = pi;
                st.press_pt = (x, y);
                if pi.is_some() {
                    let _ = SetCapture(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let hov = st.hit_test(y);
                let chov = st.hit_close_btn(x, y);
                if hov != st.selected || chov != st.close_hover {
                    st.selected = hov;
                    st.close_hover = chov;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if !TOTE_DRAGGING.load(Ordering::Acquire) {
                    if let Some(pi) = st.press_idx {
                        let dx = (x - st.press_pt.0).abs();
                        let dy = (y - st.press_pt.1).abs();
                        if dx > DRAG_THRESHOLD_PX || dy > DRAG_THRESHOLD_PX {
                            if let Some(entry) = st.entries.get(pi).cloned() {
                                st.press_idx = None;
                                let _ = ReleaseCapture();
                                TOTE_DRAGGING.store(true, Ordering::Release);
                                let dropped = perform_shell_drag(&entry.path);
                                TOTE_DRAGGING.store(false, Ordering::Release);
                                if dropped {
                                    sound::play(SoundCue::Action);
                                    hide_window(hwnd);
                                }
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            if !ptr.is_null() {
                let st = &mut *ptr;
                let pi = st.press_idx.take();
                if let Some(i) = pi {
                    if let Some(entry) = st.entries.get(i).cloned() {
                        let pos = st.toast_pos.clone();
                        let ok = copy_file_hdrop(&entry.path);
                        hide_window(hwnd);
                        if ok {
                            sound::play(SoundCue::Action);
                            show_toast_at("Файл скопирован", false, &pos);
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let _ = ReleaseCapture();
            if !ptr.is_null() {
                let st = &*ptr;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(i) = st.hit_test(y) {
                    if let Some(entry) = st.entries.get(i) {
                        if let Some(parent) = entry.path.parent() {
                            open_folder_in_arke(parent, &st.win_e_target);
                        }
                    }
                }
            }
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
            TOTE_VISIBLE.store(false, Ordering::Release);
            TOTE_DRAGGING.store(false, Ordering::Release);
            if ACTIVE_TOTE_HWND.load(Ordering::SeqCst) == hwnd.0 as isize {
                ACTIVE_TOTE_HWND.store(0, Ordering::SeqCst);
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

fn ensure_tote_hwnd() -> Option<HWND> {
    let existing = ACTIVE_TOTE_HWND.load(Ordering::SeqCst);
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
            lpfnWndProc: Some(tote_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(0x00211B18)),
            lpszClassName: TOTE_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            TOTE_CLASS,
            w!("Takt Tote"),
            WS_POPUP,
            0,
            0,
            332,
            180,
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

        let mut st = Box::new(ToteState {
            entries: Vec::new(),
            cached_rows: Vec::new(),
            header_w: "Tote \u{00B7} Recent".encode_utf16().collect(),
            count_w: Vec::new(),
            empty_w: "No recent files found".encode_utf16().collect(),
            footer_w: "Drag out \u{00B7} Click Copy \u{00B7} RMB Arke"
                .encode_utf16()
                .collect(),
            gif_w: "GIF".encode_utf16().collect(),
            raw_thumbs: Vec::new(),
            bitmaps: Vec::new(),
            bitmap_keys: Vec::new(),
            bitmaps_dirty: false,
            win_e_target: String::new(),
            toast_pos: "top-center".to_string(),
            scale: 1.0,
            win_w: 332,
            win_h: 180,
            selected: None,
            close_hover: false,
            press_idx: None,
            press_pt: (0, 0),
            factory,
            dwrite,
            title_fmt: None,
            count_fmt: None,
            item_fmt: None,
            sub_fmt: None,
            pill_fmt: None,
            gif_badge_fmt: None,
            footer_fmt: None,
            fmt_scale: 0.0,
            rt: None,
            brushes: None,
            rt_size: (0, 0),
            d2d_fail_count: 0,
        });
        st.ensure_formats(1.0);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(st) as isize);
        ACTIVE_TOTE_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = ValidateRect(hwnd, None);
        Some(hwnd)
    }
}

/// Lock-free visibility check safe to call from `WH_MOUSE_LL` / `WH_KEYBOARD_LL`.
#[inline]
pub fn is_open() -> bool {
    TOTE_VISIBLE.load(Ordering::Acquire)
}

/// Lock-free drag-active check safe to call from `WH_MOUSE_LL` / `WH_KEYBOARD_LL`.
#[inline]
pub fn is_dragging() -> bool {
    TOTE_DRAGGING.load(Ordering::Acquire)
}

/// Lock-free hit-test safe to call from `WH_MOUSE_LL`.
#[inline]
pub fn contains_point(x: i32, y: i32) -> bool {
    if !is_open() {
        return false;
    }
    x >= TOTE_RECT_L.load(Ordering::Relaxed)
        && x < TOTE_RECT_R.load(Ordering::Relaxed)
        && y >= TOTE_RECT_T.load(Ordering::Relaxed)
        && y < TOTE_RECT_B.load(Ordering::Relaxed)
}

/// Hides immediately while keeping D2D/DWrite resources warm for smooth next open.
pub fn close() {
    let raw = ACTIVE_TOTE_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        hide_window(HWND(raw as *mut _));
    } else {
        TOTE_VISIBLE.store(false, Ordering::Release);
    }
}

/// Destroys the reusable HWND on Takt shutdown.
pub fn destroy() {
    TOTE_VISIBLE.store(false, Ordering::Release);
    TOTE_DRAGGING.store(false, Ordering::Release);
    let raw = ACTIVE_TOTE_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut _));
        }
    }
}

pub fn open_or_toggle(dirs: &[String], win_e_target: &str, toast_pos: &str) {
    if is_open() {
        close();
        return;
    }
    let resolved_dirs: Vec<PathBuf> = dirs
        .iter()
        .map(|d| PathBuf::from(expand_env_vars(d)))
        .collect();
    let entries = scan_recent_files(&resolved_dirs, 6);
    let _ = open_tote_inner(
        entries,
        win_e_target.to_string(),
        toast_pos.to_string(),
        true,
    );
}

pub(crate) fn open_tote_inner(
    entries: Vec<ToteEntry>,
    win_e_target: String,
    toast_pos: String,
    show_window: bool,
) -> Option<HWND> {
    let hwnd = ensure_tote_hwnd()?;
    let gen = TOTE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let cached_rows = build_cached_rows(&entries);
    let count_w: Vec<u16> = format!("{} files", entries.len()).encode_utf16().collect();
    // UI thread never decodes WIC images synchronously — memory cache lookup only!
    let mut needs_decode = false;
    let raw_thumbs: Vec<Option<Vec<u8>>> = entries
        .iter()
        .map(|e| match lookup_cached_thumb(e) {
            Some(v) => v,
            None => {
                needs_decode = true;
                None
            }
        })
        .collect();

    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x as f32 / 96.0).clamp(1.0, 2.25);

        let rows = entries.len().max(1);
        let win_w = (332.0 * scale).round() as i32;
        let win_h = ((40.0 + rows as f32 * 52.0 + 30.0) * scale).round() as i32;
        let pad = (14.0 * scale).round() as i32;
        let x = (mi.rcWork.right - win_w - pad).max(mi.rcWork.left + pad);
        let y = mi.rcWork.top + pad;

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToteState;
        if ptr.is_null() {
            return None;
        }
        let st = &mut *ptr;
        st.entries = entries.clone();
        st.cached_rows = cached_rows;
        st.count_w = count_w;
        st.raw_thumbs = raw_thumbs.clone();
        st.bitmaps_dirty = true;
        st.win_e_target = win_e_target;
        st.toast_pos = toast_pos;
        st.scale = scale;
        st.win_w = win_w;
        st.win_h = win_h;
        st.selected = None;
        st.close_hover = false;
        st.press_idx = None;
        st.d2d_fail_count = 0;

        TOTE_RECT_L.store(x, Ordering::Relaxed);
        TOTE_RECT_T.store(y, Ordering::Relaxed);
        TOTE_RECT_R.store(x + win_w, Ordering::Relaxed);
        TOTE_RECT_B.store(y + win_h, Ordering::Relaxed);

        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, win_w, win_h, SWP_NOACTIVATE);
        if show_window {
            let _ = st.ensure_rt(hwnd);
        }

        TOTE_VISIBLE.store(true, Ordering::Release);
        if show_window {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(hwnd, None, false);
            let _ = UpdateWindow(hwnd);
            if needs_decode {
                spawn_thumb_decoder(hwnd.0 as isize, gen, entries, raw_thumbs);
            }
        }
        Some(hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW};

    static TOTE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn scan_recent_files_sorts_newest_and_skips_temps() {
        let base = std::env::temp_dir().join(format!("takt_tote_scan_{}", std::process::id()));
        let kadr_sub = base.join("Kadr").join("2026-12");
        let dl = base.join("Downloads");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&kadr_sub).unwrap();
        fs::create_dir_all(&dl).unwrap();

        fs::write(dl.join("temp.crdownload"), "partial").unwrap();
        fs::write(dl.join(".hidden"), "skip").unwrap();
        fs::write(dl.join("empty.pdf"), "").unwrap();
        fs::write(dl.join("report.pdf"), "pdfdata").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(kadr_sub.join("kadr_new.png"), "pngdata").unwrap();

        let got = scan_recent_files(&[base.join("Kadr"), dl], 6);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].name, "kadr_new.png");
        assert!(got[0].is_image);
        assert_eq!(got[1].name, "report.pdf");
        assert!(!got[1].is_image);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn tote_window_reuses_hwnd_hit_tests_and_hides() {
        let _g = TOTE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy();

        let h1 = open_tote_inner(vec![], String::new(), "top-center".to_string(), false)
            .expect("tote 1");
        assert!(is_open());
        let l = TOTE_RECT_L.load(Ordering::Relaxed);
        let t = TOTE_RECT_T.load(Ordering::Relaxed);
        assert!(contains_point(l + 10, t + 10));
        assert!(!contains_point(l - 10, t - 10));

        unsafe {
            let _ = SendMessageW(h1, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            assert!(!is_open());
            assert!(IsWindow(h1).as_bool());
        }

        let h2 = open_tote_inner(vec![], String::new(), "top-center".to_string(), false)
            .expect("tote 2");
        assert_eq!(h1, h2);
        assert!(is_open());

        destroy();
        assert!(!is_open());
        unsafe {
            assert!(!IsWindow(h1).as_bool());
        }
    }

    #[test]
    fn tote_paint_and_message_pump_never_starves_wm_timer() {
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::GetUpdateRect;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, KillTimer, PeekMessageW, SetTimer, TranslateMessage, MSG, PM_REMOVE,
            WM_PAINT, WM_TIMER,
        };

        let _g = TOTE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        destroy();

        let hwnd = open_tote_inner(vec![], String::new(), "top-center".to_string(), false)
            .expect("tote hwnd");
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
            let _ = SendMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            let mut rc = RECT::default();
            assert!(
                !GetUpdateRect(hwnd, Some(&mut rc), false).as_bool(),
                "tote HWND must be clean after WM_PAINT"
            );

            let _ = SetTimer(hwnd, 991, 15, None);
            let deadline = Instant::now() + Duration::from_millis(300);
            let mut paint_count = 0usize;
            let mut timer_fired = false;
            let mut msg = MSG::default();
            while Instant::now() < deadline {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_PAINT {
                        paint_count += 1;
                    }
                    if msg.message == WM_TIMER && msg.hwnd == hwnd && msg.wParam.0 == 991 {
                        timer_fired = true;
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            let _ = KillTimer(hwnd, 991);
            destroy();
            assert!(timer_fired, "WM_TIMER was starved by tote paint loop");
            assert!(
                paint_count <= 2,
                "unexpected repeated WM_PAINT while hidden: {paint_count}"
            );
        }
    }

    #[test]
    fn should_decode_wic_thumb_allows_any_gif_and_caps_static_images() {
        let mk = |ext: &str, size_bytes: u64| ToteEntry {
            path: PathBuf::from(format!("sample.{ext}")),
            name: format!("sample.{ext}"),
            ext: ext.to_string(),
            modified_secs: 1,
            size_bytes,
            is_image: is_image_ext(ext),
        };
        assert!(should_decode_wic_thumb(&mk("gif", 693_548_991)));
        assert!(should_decode_wic_thumb(&mk("gif", 25_314_880)));
        assert!(should_decode_wic_thumb(&mk("gif", 2 * 1024 * 1024)));
        assert!(!should_decode_wic_thumb(&mk("png", 20 * 1024 * 1024)));
        assert!(should_decode_wic_thumb(&mk("png", 324_489)));
        assert!(should_decode_wic_thumb(&mk("jpg", 842_640)));
        assert!(!should_decode_wic_thumb(&mk("pdf", 1024)));
    }

    #[test]
    fn slice_gif_first_frame_extracts_frame0_and_ignores_trailing_frames() {
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]); // 1x1, GCT flag, 2 colors
        gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]); // 6-byte GCT
        // GCE extension
        gif.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 0x0A, 0x00, 0x00, 0x00]);
        // Frame 0 descriptor + LZW min code size + 1 sub-block + terminator
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0x00]);
        gif.push(0x02);
        gif.extend_from_slice(&[0x02, 0x44, 0x01, 0x00]);
        let frame0_len = gif.len();
        // Simulated huge trailing frames
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0x00]);
        gif.extend(std::iter::repeat(0xAA).take(4096));

        let sliced = slice_gif_first_frame(&gif).expect("should slice frame 0");
        assert_eq!(sliced.len(), frame0_len + 1);
        assert_eq!(*sliced.last().unwrap(), 0x3B);
        assert_eq!(&sliced[..frame0_len], &gif[..frame0_len]);

        // Reject invalid and truncated inputs
        assert!(slice_gif_first_frame(b"PNG").is_none());
        assert!(slice_gif_first_frame(&gif[..frame0_len - 2]).is_none());
    }

    #[test]
    fn scan_recent_files_skips_arbitrary_downloads_subfolders_but_keeps_kadr_date_subfolders() {
        let base = std::env::temp_dir().join(format!("takt_tote_shallow_{}", std::process::id()));
        let kadr_sub = base.join("Kadr").join("2026-12");
        let dl_nested = base.join("Downloads").join("unpacked_repo");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&kadr_sub).unwrap();
        fs::create_dir_all(&dl_nested).unwrap();

        fs::write(dl_nested.join("nested.png"), "skip").unwrap();
        fs::write(base.join("Downloads").join("report.pdf"), "keep").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(kadr_sub.join("shot.png"), "keep").unwrap();

        let got = scan_recent_files(&[base.join("Kadr"), base.join("Downloads")], 6);
        let names: Vec<&str> = got.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["shot.png", "report.pdf"]);

        let _ = fs::remove_dir_all(&base);
    }
}

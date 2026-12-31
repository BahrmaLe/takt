//! Active Windows desktop wallpaper loader with WIC downscale + 3-pass separable box blur
//! and dark glass tint, cached as premultiplied BGRA for Direct2D `ID2D1Bitmap` rendering.

use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use windows::core::PCWSTR;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

const BLUR_W: u32 = 360;
const BLUR_H: u32 = 225;
const SHARP_W: u32 = 960;
const SHARP_H: u32 = 600;
const BLUR_RADIUS: usize = 12;
const DARK_TINT_MUL: f32 = 0.72;

#[derive(Clone, Debug)]
pub struct BlurredWallpaper {
    pub width: u32,
    pub height: u32,
    /// Premultiplied 32-bit BGRA (`width * height * 4` bytes).
    pub bgra: Vec<u8>,
    pub sharp_width: u32,
    pub sharp_height: u32,
    /// Unblurred full-brightness premultiplied 32-bit BGRA (`sharp_width * sharp_height * 4`).
    pub sharp_bgra: Vec<u8>,
    pub signature: u64,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn resolve_wallpaper_path() -> Option<PathBuf> {
    let mut buf = vec![0u16; 512];
    unsafe {
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len > 0 {
                let p = PathBuf::from(OsString::from_wide(&buf[..len]));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let p = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Themes")
            .join("TranscodedWallpaper");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn file_signature(path: &Path) -> u64 {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    if let Ok(meta) = std::fs::metadata(path) {
        meta.len().hash(&mut h);
        if let Ok(m) = meta.modified() {
            if let Ok(d) = m.duration_since(UNIX_EPOCH) {
                d.as_secs().hash(&mut h);
            }
        }
    }
    h.finish()
}

/// Fast 3-pass separable box blur approximating a smooth Gaussian blur in-place.
pub fn blur_bgra_in_place(buf: &mut [u8], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 || radius == 0 || buf.len() < w * h * 4 {
        return;
    }
    let mut tmp = vec![0u8; w * h * 4];
    let r = radius.min(w.max(h));
    let div = (r * 2 + 1) as u32;

    for _pass in 0..3 {
        // Horizontal pass: buf -> tmp
        for y in 0..h {
            let row = y * w * 4;
            let mut sum = [0u32; 3];
            for dx in -(r as isize)..=(r as isize) {
                let sx = dx.clamp(0, (w - 1) as isize) as usize;
                let idx = row + sx * 4;
                sum[0] += buf[idx] as u32;
                sum[1] += buf[idx + 1] as u32;
                sum[2] += buf[idx + 2] as u32;
            }
            for x in 0..w {
                let out = row + x * 4;
                tmp[out] = (sum[0] / div) as u8;
                tmp[out + 1] = (sum[1] / div) as u8;
                tmp[out + 2] = (sum[2] / div) as u8;
                tmp[out + 3] = 255;

                let remove_x = (x as isize - r as isize).clamp(0, (w - 1) as isize) as usize;
                let add_x = (x as isize + r as isize + 1).clamp(0, (w - 1) as isize) as usize;
                let r_idx = row + remove_x * 4;
                let a_idx = row + add_x * 4;
                sum[0] = sum[0] + buf[a_idx] as u32 - buf[r_idx] as u32;
                sum[1] = sum[1] + buf[a_idx + 1] as u32 - buf[r_idx + 1] as u32;
                sum[2] = sum[2] + buf[a_idx + 2] as u32 - buf[r_idx + 2] as u32;
            }
        }
        // Vertical pass: tmp -> buf
        for x in 0..w {
            let mut sum = [0u32; 3];
            for dy in -(r as isize)..=(r as isize) {
                let sy = dy.clamp(0, (h - 1) as isize) as usize;
                let idx = (sy * w + x) * 4;
                sum[0] += tmp[idx] as u32;
                sum[1] += tmp[idx + 1] as u32;
                sum[2] += tmp[idx + 2] as u32;
            }
            for y in 0..h {
                let out = (y * w + x) * 4;
                buf[out] = (sum[0] / div) as u8;
                buf[out + 1] = (sum[1] / div) as u8;
                buf[out + 2] = (sum[2] / div) as u8;
                buf[out + 3] = 255;

                let remove_y = (y as isize - r as isize).clamp(0, (h - 1) as isize) as usize;
                let add_y = (y as isize + r as isize + 1).clamp(0, (h - 1) as isize) as usize;
                let r_idx = (remove_y * w + x) * 4;
                let a_idx = (add_y * w + x) * 4;
                sum[0] = sum[0] + tmp[a_idx] as u32 - tmp[r_idx] as u32;
                sum[1] = sum[1] + tmp[a_idx + 1] as u32 - tmp[r_idx + 1] as u32;
                sum[2] = sum[2] + tmp[a_idx + 2] as u32 - tmp[r_idx + 2] as u32;
            }
        }
    }
}

fn darken_bgra_in_place(buf: &mut [u8], mul: f32) {
    let m = mul.clamp(0.0, 1.0);
    for px in buf.chunks_exact_mut(4) {
        px[0] = (px[0] as f32 * m).round() as u8;
        px[1] = (px[1] as f32 * m).round() as u8;
        px[2] = (px[2] as f32 * m).round() as u8;
        px[3] = 255;
    }
}

fn fallback_gradient_wallpaper(w: u32, h: u32, signature: u64) -> BlurredWallpaper {
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let ny = y as f32 / (h.max(1) as f32);
        for x in 0..w {
            let nx = x as f32 / (w.max(1) as f32);
            let dx = nx - 0.5;
            let dy = ny - 0.42;
            let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 1.45).clamp(0.0, 1.0);
            let r = (14.0 + glow * 26.0 + ny * 6.0).clamp(0.0, 255.0) as u8;
            let g = (18.0 + glow * 34.0 + ny * 8.0).clamp(0.0, 255.0) as u8;
            let b = (30.0 + glow * 58.0 + (1.0 - ny) * 10.0).clamp(0.0, 255.0) as u8;
            let idx = ((y * w + x) * 4) as usize;
            bgra[idx] = b;
            bgra[idx + 1] = g;
            bgra[idx + 2] = r;
            bgra[idx + 3] = 255;
        }
    }
    BlurredWallpaper {
        width: w,
        height: h,
        sharp_width: w,
        sharp_height: h,
        sharp_bgra: bgra.clone(),
        bgra,
        signature,
    }
}

fn decode_with_wic(path: &Path, w: u32, h: u32) -> Option<Vec<u8>> {
    let wpath = wide_null(&path.to_string_lossy());
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wpath.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, w, h, WICBitmapInterpolationModeFant)
            .ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let stride = w * 4;
        let mut bgra = vec![0u8; (stride * h) as usize];
        converter.CopyPixels(std::ptr::null(), stride, &mut bgra).ok()?;
        Some(bgra)
    }
}

/// Loads and blurs the active Windows desktop wallpaper when its signature changes.
/// Returns `None` if `last_sig` already matches the current wallpaper.
pub fn load_if_changed(last_sig: u64) -> Option<BlurredWallpaper> {
    let path_opt = resolve_wallpaper_path();
    let sig = path_opt
        .as_deref()
        .map(file_signature)
        .unwrap_or(0xDEAD_BEEF_1234_5678);
    if sig == last_sig {
        return None;
    }
    if let Some(ref p) = path_opt {
        if let Some(mut bgra) = decode_with_wic(p, BLUR_W, BLUR_H) {
            let sharp_bgra = decode_with_wic(p, SHARP_W, SHARP_H);
            blur_bgra_in_place(&mut bgra, BLUR_W as usize, BLUR_H as usize, BLUR_RADIUS);
            darken_bgra_in_place(&mut bgra, DARK_TINT_MUL);
            let (sharp_width, sharp_height, sharp_bgra) = match sharp_bgra {
                Some(sb) => (SHARP_W, SHARP_H, sb),
                None => (BLUR_W, BLUR_H, bgra.clone()),
            };
            return Some(BlurredWallpaper {
                width: BLUR_W,
                height: BLUR_H,
                bgra,
                sharp_width,
                sharp_height,
                sharp_bgra,
                signature: sig,
            });
        }
    }
    Some(fallback_gradient_wallpaper(BLUR_W, BLUR_H, sig))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_bgra_smooths_sharp_impulse_and_preserves_alpha() {
        let w = 24usize;
        let h = 24usize;
        let mut buf = vec![0u8; w * h * 4];
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let mid = (12 * w + 12) * 4;
        buf[mid] = 255;
        buf[mid + 1] = 200;
        buf[mid + 2] = 100;

        blur_bgra_in_place(&mut buf, w, h, 3);
        assert!(buf[mid] < 100, "center impulse should spread out");
        assert!(buf[mid + 4] > 0, "neighbor should receive blurred energy");
        assert_eq!(buf[mid + 3], 255);
    }

    #[test]
    fn fallback_gradient_produces_non_black_wallpaper() {
        let wp = fallback_gradient_wallpaper(64, 36, 42);
        assert_eq!(wp.bgra.len(), 64 * 36 * 4);
        assert_eq!(wp.sharp_bgra.len(), 64 * 36 * 4);
        let mid = ((18 * 64 + 32) * 4) as usize;
        assert!(wp.bgra[mid] > wp.bgra[0]);
        assert!(wp.bgra[mid + 3] == 255);
    }
}

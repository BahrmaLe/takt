//! Hybrid `Look Up` engine for Takt (3-finger tap or `Alt+Shift+L`):
//! - Extracts highlighted text or token under cursor via UI Automation (`GetSelection`,
//!   `RangeFromPoint`, `ValuePattern`, `CurrentName`).
//! - Offline evaluators: HEX/RGB colors, data sizes, units, reference currencies (`FX ≈`),
//!   Unix timestamps, and safe arithmetic formulas.
//! - Online EN↔RU translation via WinHTTP (`translate.googleapis.com`, zero cookies/telemetry,
//!   1.8s timeout, pure zero-dependency JSON array parser).

use chrono::{DateTime, Local, Utc};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::POINT;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationValuePattern, TextUnit_Line, TextUnit_Word, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

#[derive(Clone, Debug, PartialEq)]
pub struct LookupCard {
    pub query: String,
    pub badge: String,
    pub headline: String,
    pub detail: String,
    pub copy_value: String,
    pub color_rgb: Option<(u8, u8, u8)>,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn trim_query(s: &str) -> String {
    let clean = s
        .replace('\u{FFFC}', "")
        .replace(['\r', '\n', '\t'], " ")
        .trim()
        .trim_matches(|c: char| {
            matches!(
                c,
                ',' | ';'
                    | ':'
                    | '"'
                    | '\''
                    | '`'
                    | '<'
                    | '>'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '«'
                    | '»'
                    | '•'
                    | '·'
                    | '—'
                    | '–'
            )
        })
        .trim()
        .to_string();
    clean.chars().take(96).collect()
}

fn is_unit_word(nw_low: &str) -> bool {
    matches!(
        nw_low,
        "b" | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "kib"
            | "mib"
            | "gib"
            | "km"
            | "mi"
            | "m"
            | "ft"
            | "cm"
            | "mm"
            | "in"
            | "kg"
            | "lb"
            | "lbs"
            | "g"
            | "oz"
            | "c"
            | "f"
            | "k"
            | "°c"
            | "°f"
            | "px"
            | "rem"
            | "pt"
            | "usd"
            | "eur"
            | "gbp"
            | "rub"
            | "cny"
            | "₽"
            | "$"
            | "€"
            | "£"
    )
}

fn extract_word_at_ratio(text: &str, ratio: f64) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = ((chars.len() as f64) * ratio.clamp(0.0, 1.0)).floor() as usize;
    let idx = idx.min(chars.len() - 1);
    let is_tok = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '#' | '$' | '€' | '£' | '₽' | '°' | '.');
    let mut probe = idx;
    if !is_tok(chars[probe]) {
        if probe > 0 && is_tok(chars[probe - 1]) {
            probe -= 1;
        } else if probe + 1 < chars.len() && is_tok(chars[probe + 1]) {
            probe += 1;
        } else {
            return None;
        }
    }
    let mut start = probe;
    while start > 0 && is_tok(chars[start - 1]) {
        start -= 1;
    }
    let mut end = probe + 1;
    while end < chars.len() && is_tok(chars[end]) {
        end += 1;
    }
    let word: String = chars[start..end].iter().collect();
    let trimmed = trim_query(word.trim_end_matches('.'));
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn expand_compound_token_in_line(line: &str, word: &str) -> String {
    let line_trim = line.trim();
    let word_trim = word.trim();
    if word_trim.is_empty() {
        return String::new();
    }
    let Some(pos) = line_trim.find(word_trim) else {
        return trim_query(word_trim);
    };
    let end = pos + word_trim.len();

    // Expand backwards to include #, $, €, £, ₽, -, +, (, digits for compound tokens
    let mut start_b = pos;
    while start_b > 0 {
        let Some(prev) = line_trim[..start_b].chars().next_back() else {
            break;
        };
        if prev.is_alphanumeric()
            || matches!(
                prev,
                '#' | '$' | '€' | '£' | '₽' | '.' | ',' | '_' | '-' | '+' | '*' | '/' | '%' | '°'
            )
        {
            start_b -= prev.len_utf8();
        } else {
            break;
        }
    }

    // Expand forwards to include attached decimal/units/hex/arithmetic/parentheses
    let mut end_b = end;
    let bytes_len = line_trim.len();
    while end_b < bytes_len {
        let Some(next) = line_trim[end_b..].chars().next() else {
            break;
        };
        if next.is_alphanumeric()
            || matches!(
                next,
                '.' | '_' | '-' | '+' | '*' | '/' | '%' | '°' | '€' | '$' | '£' | '₽'
            )
        {
            end_b += next.len_utf8();
        } else {
            break;
        }
    }

    let mut tok = line_trim[start_b..end_b].to_string();

    // Capture rgb(r, g, b) if cursor landed on rgb or numbers
    let low_line = line_trim.to_ascii_lowercase();
    if let Some(rgb_start) = low_line.find("rgb(") {
        if let Some(rel_end) = low_line[rgb_start..].find(')') {
            let rgb_end = rgb_start + rel_end + 1;
            if pos >= rgb_start && pos <= rgb_end {
                return line_trim[rgb_start..rgb_end].to_string();
            }
        }
    }

    // Include one trailing unit word separated by a single space (e.g. "2.5 GB", "49 USD", "25 °C")
    let after = line_trim[end_b..].trim_start_matches(' ');
    if !after.is_empty() {
        let next_word = after
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}'))
            .next()
            .unwrap_or("");
        let nw_low = next_word.trim_end_matches('.').to_ascii_lowercase();
        if is_unit_word(&nw_low) && tok.chars().any(|c| c.is_ascii_digit()) {
            tok.push(' ');
            tok.push_str(next_word.trim_end_matches('.'));
        }
    }

    // Symmetric backward check: hovering the unit half of "2.5 GB" / "25 °C" attaches the number.
    let tok_low = tok.trim_end_matches('.').to_ascii_lowercase();
    if is_unit_word(&tok_low) && !tok.chars().any(|c| c.is_ascii_digit()) {
        let before = line_trim[..start_b].trim_end_matches(' ');
        if let Some(prev_word) = before
            .rsplit(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | '[' | '{'))
            .next()
            .filter(|w| !w.is_empty() && w.chars().any(|c| c.is_ascii_digit()))
        {
            tok = format!("{prev_word} {tok}");
        }
    }

    // Trim trailing dot/sentence punctuation if not part of a number
    while tok.ends_with('.') || tok.ends_with(',') || tok.ends_with(';') || tok.ends_with(':') {
        tok.pop();
    }
    trim_query(&tok)
}

unsafe fn range_word_at(tp: &IUIAutomationTextPattern, pt: POINT) -> Option<String> {
    let range = tp.RangeFromPoint(pt).ok()?;
    let word = range
        .Clone()
        .ok()
        .and_then(|r| {
            r.ExpandToEnclosingUnit(TextUnit_Word).ok()?;
            r.GetText(64).ok().map(|b| b.to_string())
        })
        .unwrap_or_default();
    let line = range
        .Clone()
        .ok()
        .and_then(|r| {
            r.ExpandToEnclosingUnit(TextUnit_Line).ok()?;
            r.GetText(256).ok().map(|b| b.to_string())
        })
        .unwrap_or_default();
    if word.trim().is_empty() {
        return None;
    }
    let clean_word = trim_query(&word);
    if clean_word.is_empty() {
        return None;
    }
    let tok = if !line.trim().is_empty() {
        expand_compound_token_in_line(&line, &clean_word)
    } else {
        clean_word
    };
    if tok.is_empty() {
        None
    } else {
        Some(tok)
    }
}

fn try_extract_from_text_pattern(el: &IUIAutomationElement, pt: POINT) -> Option<String> {
    unsafe {
        let tp_obj = el.GetCurrentPattern(UIA_TextPatternId).ok()?;
        let tp = tp_obj.cast::<IUIAutomationTextPattern>().ok()?;

        // 1. Cursor word first (with small horizontal nudges for thin glyph boundaries/padding).
        let cursor_opt = range_word_at(&tp, pt)
            .or_else(|| range_word_at(&tp, POINT { x: pt.x - 4, y: pt.y }))
            .or_else(|| range_word_at(&tp, POINT { x: pt.x + 4, y: pt.y }));

        // 2. Active selection: prefer only when cursor is inside it OR RangeFromPoint found nothing.
        let sel_opt = tp.GetSelection().ok().and_then(|sel_arr| {
            let len = sel_arr.Length().ok()?;
            if len <= 0 {
                return None;
            }
            let range = sel_arr.GetElement(0).ok()?;
            let txt = range.GetText(120).ok()?;
            let s = trim_query(&txt.to_string());
            if !s.is_empty() && s.chars().count() <= 96 {
                Some(s)
            } else {
                None
            }
        });

        match (sel_opt, cursor_opt) {
            (Some(sel), Some(cw)) => {
                if sel.to_lowercase().contains(&cw.to_lowercase()) {
                    Some(sel)
                } else {
                    Some(cw)
                }
            }
            (None, Some(cw)) => Some(cw),
            (Some(sel), None) => Some(sel),
            (None, None) => None,
        }
    }
}

/// Inspects UI Automation under the current cursor position and returns `(token, x, y)`.
pub fn extract_token_at_cursor() -> Option<(String, i32, i32)> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;

        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let found = (|| -> Option<String> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = uia.ElementFromPoint(pt).ok()?;

            // 1. Walk up to 16 UIA ancestors for Document/TextPattern BEFORE CurrentName fallback
            //    (Chromium/Electron hosts TextPattern 6-10 levels above leaf Text/ListItem nodes).
            let walker = uia.ControlViewWalker().ok();
            let mut cur = el.clone();
            for _ in 0..16 {
                if let Some(tok) = try_extract_from_text_pattern(&cur, pt) {
                    return Some(tok);
                }
                let Some(ref w) = walker else { break };
                match w.GetParentElement(&cur) {
                    Ok(parent) => cur = parent,
                    Err(_) => break,
                }
            }

            // 2. Fallback: ValuePattern or CurrentName if no ancestor TextPattern yielded text.
            if let Ok(vp_obj) = el.GetCurrentPattern(UIA_ValuePatternId) {
                if let Ok(vp) = vp_obj.cast::<IUIAutomationValuePattern>() {
                    if let Ok(val) = vp.CurrentValue() {
                        let s = trim_query(&val.to_string());
                        if !s.is_empty() && s.chars().count() <= 64 {
                            return Some(s);
                        }
                    }
                }
            }
            if let Ok(name) = el.CurrentName() {
                let s = trim_query(&name.to_string());
                if !s.is_empty() {
                    if s.chars().count() <= 64 {
                        return Some(s);
                    }
                    if let Ok(rect) = el.CurrentBoundingRectangle() {
                        let width = rect.right - rect.left;
                        let height = rect.bottom - rect.top;
                        if width > 0 && height > 0 && height <= 56 {
                            let ratio = ((pt.x - rect.left) as f64 / width as f64).clamp(0.0, 1.0);
                            if let Some(w) = extract_word_at_ratio(&s, ratio) {
                                return Some(w);
                            }
                        }
                    }
                }
            }
            None
        })();
        CoUninitialize();
        found.map(|s| (s, pt.x, pt.y))
    }
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "NaN".to_string();
    }
    let abs = v.abs();
    if abs >= 1000.0 && (v.fract().abs() < 1e-6) {
        let s = format!("{}", v.round() as i64);
        let neg = s.starts_with('-');
        let digits = if neg { &s[1..] } else { &s[..] };
        let mut out = String::with_capacity(s.len() + digits.len() / 3);
        if neg {
            out.push('-');
        }
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                out.push(' ');
            }
            out.push(ch);
        }
        return out;
    }
    if v.fract().abs() < 1e-6 {
        return format!("{:.0}", v);
    }
    let s = if abs >= 100.0 {
        format!("{v:.2}")
    } else if abs >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-6 {
        return (0, 0, (l * 100.0).round() as u8);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - rf).abs() < 1e-6 {
        let seg = (gf - bf) / d;
        if gf < bf { seg + 6.0 } else { seg }
    } else if (max - gf).abs() < 1e-6 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    (
        ((h * 60.0).round() as i32).rem_euclid(360) as u16,
        (s * 100.0).round() as u8,
        (l * 100.0).round() as u8,
    )
}

fn parse_color(raw: &str) -> Option<LookupCard> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let mut cs = hex.chars();
            let r = u8::from_str_radix(&format!("{0}{0}", cs.next()?), 16).ok()?;
            let g = u8::from_str_radix(&format!("{0}{0}", cs.next()?), 16).ok()?;
            let b = u8::from_str_radix(&format!("{0}{0}", cs.next()?), 16).ok()?;
            let (h, sat, l) = rgb_to_hsl(r, g, b);
            let norm = format!("#{r:02X}{g:02X}{b:02X}");
            return Some(LookupCard {
                query: s.to_string(),
                badge: "COLOR".to_string(),
                headline: norm.clone(),
                detail: format!("RGB({r}, {g}, {b}) \u{00B7} HSL({h}\u{00B0}, {sat}%, {l}%)"),
                copy_value: norm,
                color_rgb: Some((r, g, b)),
            });
        }
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let (h, sat, l) = rgb_to_hsl(r, g, b);
            let norm = format!("#{r:02X}{g:02X}{b:02X}");
            return Some(LookupCard {
                query: s.to_string(),
                badge: "COLOR".to_string(),
                headline: norm.clone(),
                detail: format!("RGB({r}, {g}, {b}) \u{00B7} HSL({h}\u{00B0}, {sat}%, {l}%)"),
                copy_value: norm,
                color_rgb: Some((r, g, b)),
            });
        }
    }
    let low = s.to_ascii_lowercase();
    if let Some(inner) = low.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r: u8 = parts[0].parse().ok()?;
            let g: u8 = parts[1].parse().ok()?;
            let b: u8 = parts[2].parse().ok()?;
            let (h, sat, l) = rgb_to_hsl(r, g, b);
            let norm = format!("#{r:02X}{g:02X}{b:02X}");
            return Some(LookupCard {
                query: s.to_string(),
                badge: "COLOR".to_string(),
                headline: norm.clone(),
                detail: format!("RGB({r}, {g}, {b}) \u{00B7} HSL({h}\u{00B0}, {sat}%, {l}%)"),
                copy_value: norm,
                color_rgb: Some((r, g, b)),
            });
        }
    }
    None
}

fn split_number_and_suffix(s: &str) -> Option<(f64, String)> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let mut end = 0usize;
    let mut saw_digit = false;
    for (i, ch) in t.char_indices() {
        if ch.is_ascii_digit() {
            saw_digit = true;
            end = i + 1;
        } else if (ch == '.' || ch == ',') && saw_digit {
            end = i + 1;
        } else if ch == '-' && i == 0 {
            end = i + 1;
        } else {
            break;
        }
    }
    if !saw_digit || end == 0 {
        return None;
    }
    let num_str = t[..end].replace(',', ".");
    let val: f64 = num_str.parse().ok()?;
    let suffix = t[end..].trim().to_string();
    if suffix.is_empty() {
        return None;
    }
    Some((val, suffix))
}

fn parse_data_size(raw: &str) -> Option<LookupCard> {
    let (val, unit_raw) = split_number_and_suffix(raw)?;
    if val < 0.0 {
        return None;
    }
    let u = unit_raw.to_ascii_lowercase();
    let bytes = match u.as_str() {
        "b" | "byte" | "bytes" => val,
        "kb" => val * 1_000.0,
        "mb" => val * 1_000_000.0,
        "gb" => val * 1_000_000_000.0,
        "tb" => val * 1_000_000_000_000.0,
        "kib" => val * 1024.0,
        "mib" => val * 1024.0 * 1024.0,
        "gib" => val * 1024.0 * 1024.0 * 1024.0,
        "tib" => val * 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };

    let (headline, detail, copy_value) = if bytes >= 1_000_000_000_000.0 {
        let gb = bytes / 1_000_000_000.0;
        let tib = bytes / (1024.0_f64.powi(4));
        (
            format!("{} GB", fmt_num(gb)),
            format!("{} TiB \u{00B7} {} MB", fmt_num(tib), fmt_num(bytes / 1_000_000.0)),
            fmt_num(gb),
        )
    } else if bytes >= 1_000_000_000.0 {
        let mb = bytes / 1_000_000.0;
        let gib = bytes / (1024.0_f64.powi(3));
        (
            format!("{} MB", fmt_num(mb)),
            format!("{} GiB \u{00B7} {} MiB", fmt_num(gib), fmt_num(bytes / (1024.0 * 1024.0))),
            fmt_num(mb),
        )
    } else if bytes >= 1_000_000.0 {
        let kb = bytes / 1_000.0;
        let mib = bytes / (1024.0 * 1024.0);
        (
            format!("{} MiB", fmt_num(mib)),
            format!("{} KB \u{00B7} {} B", fmt_num(kb), fmt_num(bytes)),
            fmt_num(mib),
        )
    } else {
        let kb = bytes / 1_000.0;
        let kib = bytes / 1024.0;
        (
            format!("{} KiB", fmt_num(kib)),
            format!("{} KB \u{00B7} {} B", fmt_num(kb), fmt_num(bytes)),
            fmt_num(kib),
        )
    };

    Some(LookupCard {
        query: raw.trim().to_string(),
        badge: "DATA".to_string(),
        headline,
        detail,
        copy_value,
        color_rgb: None,
    })
}

fn parse_units(raw: &str) -> Option<LookupCard> {
    let (val, unit_raw) = split_number_and_suffix(raw)?;
    let u = unit_raw.to_ascii_lowercase();
    let (headline, detail, copy_value) = match u.as_str() {
        "km" => {
            let mi = val * 0.621_371;
            (format!("{} mi", fmt_num(mi)), format!("{} m", fmt_num(val * 1000.0)), fmt_num(mi))
        }
        "mi" => {
            let km = val * 1.609_344;
            (format!("{} km", fmt_num(km)), format!("{} m", fmt_num(km * 1000.0)), fmt_num(km))
        }
        "m" => {
            let ft = val * 3.280_84;
            (format!("{} ft", fmt_num(ft)), format!("{} cm", fmt_num(val * 100.0)), fmt_num(ft))
        }
        "ft" => {
            let m = val * 0.3048;
            (format!("{} m", fmt_num(m)), format!("{} cm", fmt_num(m * 100.0)), fmt_num(m))
        }
        "cm" => {
            let inch = val / 2.54;
            (format!("{} in", fmt_num(inch)), format!("{} mm", fmt_num(val * 10.0)), fmt_num(inch))
        }
        "mm" => {
            let inch = val / 25.4;
            (format!("{} in", fmt_num(inch)), format!("{} cm", fmt_num(val / 10.0)), fmt_num(inch))
        }
        "in" => {
            let cm = val * 2.54;
            (format!("{} cm", fmt_num(cm)), format!("{} mm", fmt_num(cm * 10.0)), fmt_num(cm))
        }
        "kg" => {
            let lb = val * 2.204_623;
            (format!("{} lb", fmt_num(lb)), format!("{} g", fmt_num(val * 1000.0)), fmt_num(lb))
        }
        "lb" | "lbs" => {
            let kg = val * 0.453_592;
            (format!("{} kg", fmt_num(kg)), format!("{} g", fmt_num(kg * 1000.0)), fmt_num(kg))
        }
        "g" => {
            let oz = val * 0.035_274;
            (format!("{} oz", fmt_num(oz)), format!("{} kg", fmt_num(val / 1000.0)), fmt_num(oz))
        }
        "oz" => {
            let g = val * 28.3495;
            (format!("{} g", fmt_num(g)), format!("{} kg", fmt_num(g / 1000.0)), fmt_num(g))
        }
        "°c" | "c" => {
            let f = val * 9.0 / 5.0 + 32.0;
            let k = val + 273.15;
            (format!("{} \u{00B0}F", fmt_num(f)), format!("{} K", fmt_num(k)), fmt_num(f))
        }
        "°f" | "f" => {
            let c = (val - 32.0) * 5.0 / 9.0;
            let k = c + 273.15;
            (format!("{} \u{00B0}C", fmt_num(c)), format!("{} K", fmt_num(k)), fmt_num(c))
        }
        "px" => {
            let rem = val / 16.0;
            let pt = val * 0.75;
            (format!("{} rem", fmt_num(rem)), format!("{} pt (base 16px)", fmt_num(pt)), fmt_num(rem))
        }
        "rem" => {
            let px = val * 16.0;
            let pt = px * 0.75;
            (format!("{} px", fmt_num(px)), format!("{} pt (base 16px)", fmt_num(pt)), fmt_num(px))
        }
        "pt" => {
            let px = val / 0.75;
            let rem = px / 16.0;
            (format!("{} px", fmt_num(px)), format!("{} rem (base 16px)", fmt_num(rem)), fmt_num(px))
        }
        _ => return None,
    };

    Some(LookupCard {
        query: raw.trim().to_string(),
        badge: "UNIT".to_string(),
        headline,
        detail,
        copy_value,
        color_rgb: None,
    })
}

fn parse_currency(raw: &str) -> Option<LookupCard> {
    let t = raw.trim();
    let (amount, code) = if let Some(rest) = t.strip_prefix('$') {
        (rest.trim().replace(',', ".").parse::<f64>().ok()?, "USD")
    } else if let Some(rest) = t.strip_prefix('€') {
        (rest.trim().replace(',', ".").parse::<f64>().ok()?, "EUR")
    } else if let Some(rest) = t.strip_prefix('£') {
        (rest.trim().replace(',', ".").parse::<f64>().ok()?, "GBP")
    } else if let Some(rest) = t.strip_prefix('₽') {
        (rest.trim().replace(',', ".").parse::<f64>().ok()?, "RUB")
    } else {
        let (val, suf) = split_number_and_suffix(t)?;
        let c = match suf.to_ascii_lowercase().as_str() {
            "$" | "usd" => "USD",
            "€" | "eur" => "EUR",
            "£" | "gbp" => "GBP",
            "₽" | "rub" | "руб" => "RUB",
            "cny" | "¥" => "CNY",
            _ => return None,
        };
        (val, c)
    };
    if !amount.is_finite() || amount < 0.0 {
        return None;
    }

    // Approximate offline reference rates to RUB (explicitly marked `offline ref ≈`)
    const USD_RUB: f64 = 96.0;
    const EUR_RUB: f64 = 104.0;
    const GBP_RUB: f64 = 122.0;
    const CNY_RUB: f64 = 13.3;

    let rub = match code {
        "USD" => amount * USD_RUB,
        "EUR" => amount * EUR_RUB,
        "GBP" => amount * GBP_RUB,
        "CNY" => amount * CNY_RUB,
        _ => amount,
    };
    let usd = rub / USD_RUB;
    let eur = rub / EUR_RUB;

    let (headline, detail, copy_value) = if code == "RUB" {
        (
            format!("\u{2248} ${}", fmt_num(usd)),
            format!("\u{2248} \u{20AC}{} \u{00B7} offline ref", fmt_num(eur)),
            fmt_num(usd),
        )
    } else if code == "USD" {
        (
            format!("\u{2248} {} \u{20BD}", fmt_num(rub)),
            format!("\u{2248} \u{20AC}{} \u{00B7} offline ref", fmt_num(eur)),
            fmt_num(rub),
        )
    } else {
        (
            format!("\u{2248} {} \u{20BD}", fmt_num(rub)),
            format!("\u{2248} ${} \u{00B7} offline ref", fmt_num(usd)),
            fmt_num(rub),
        )
    };

    Some(LookupCard {
        query: t.to_string(),
        badge: "FX \u{2248}".to_string(),
        headline,
        detail,
        copy_value,
        color_rgb: None,
    })
}

fn parse_unix_timestamp(raw: &str) -> Option<LookupCard> {
    let t = raw.trim();
    if !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: i64 = t.parse().ok()?;
    let secs = if (1_000_000_000..=4_102_444_800).contains(&val) {
        val
    } else if (1_000_000_000_000..=4_102_444_800_000).contains(&val) {
        val / 1000
    } else {
        return None;
    };
    let dt_utc: DateTime<Utc> = DateTime::from_timestamp(secs, 0)?;
    let dt_local = dt_utc.with_timezone(&Local);
    let now_secs = Utc::now().timestamp();
    let diff = now_secs - secs;
    let rel = if diff.abs() < 60 {
        format!("{}s {}", diff.abs(), if diff >= 0 { "ago" } else { "ahead" })
    } else if diff.abs() < 3600 {
        format!("{}m {}", diff.abs() / 60, if diff >= 0 { "ago" } else { "ahead" })
    } else if diff.abs() < 86_400 {
        format!("{}h {}", diff.abs() / 3600, if diff >= 0 { "ago" } else { "ahead" })
    } else {
        format!("{}d {}", diff.abs() / 86_400, if diff >= 0 { "ago" } else { "ahead" })
    };
    let headline = dt_local.format("%Y-%m-%d %H:%M:%S").to_string();
    Some(LookupCard {
        query: t.to_string(),
        badge: "UNIX".to_string(),
        headline: headline.clone(),
        detail: format!("{} UTC \u{00B7} {rel}", dt_utc.format("%Y-%m-%d %H:%M")),
        copy_value: headline,
        color_rgb: None,
    })
}

struct ExprParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ExprParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        loop {
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b'+') => {
                    self.pos += 1;
                    lhs += self.parse_term()?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_factor()?;
        loop {
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b'*') => {
                    self.pos += 1;
                    lhs *= self.parse_factor()?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let rhs = self.parse_factor()?;
                    if rhs.abs() < 1e-12 {
                        return None;
                    }
                    lhs /= rhs;
                }
                Some(b'%') => {
                    self.pos += 1;
                    let rhs = self.parse_factor()?;
                    if rhs.abs() < 1e-12 {
                        return None;
                    }
                    lhs %= rhs;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_factor(&mut self) -> Option<f64> {
        self.skip_ws();
        match self.bytes.get(self.pos) {
            Some(b'-') => {
                self.pos += 1;
                Some(-self.parse_factor()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.parse_factor()
            }
            Some(b'(') => {
                self.pos += 1;
                let v = self.parse_expr()?;
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b')') {
                    return None;
                }
                self.pos += 1;
                Some(v)
            }
            _ => {
                let start = self.pos;
                let mut saw_digit = false;
                while self.pos < self.bytes.len()
                    && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'.')
                {
                    if self.bytes[self.pos].is_ascii_digit() {
                        saw_digit = true;
                    }
                    self.pos += 1;
                }
                if !saw_digit {
                    return None;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
                s.parse::<f64>().ok()
            }
        }
    }
}

fn parse_formula(raw: &str) -> Option<LookupCard> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 64 {
        return None;
    }
    let has_op = t
        .bytes()
        .any(|b| matches!(b, b'+' | b'-' | b'*' | b'/' | b'%'));
    if !has_op
        || !t
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-' | b'*' | b'/' | b'%' | b'(' | b')' | b' '))
    {
        return None;
    }
    let mut p = ExprParser {
        bytes: t.as_bytes(),
        pos: 0,
    };
    let val = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.bytes.len() || !val.is_finite() {
        return None;
    }
    let formatted = fmt_num(val);
    Some(LookupCard {
        query: t.to_string(),
        badge: "CALC".to_string(),
        headline: format!("= {formatted}"),
        detail: format!("Expression: {t}"),
        copy_value: formatted,
        color_rgb: None,
    })
}

/// Pure offline lookup evaluator (colors, data sizes, units, FX ≈, Unix time, arithmetic).
pub fn evaluate_offline_lookup(raw: &str) -> Option<LookupCard> {
    let clean = raw.trim();
    if clean.is_empty() {
        return None;
    }
    parse_color(clean)
        .or_else(|| parse_currency(clean))
        .or_else(|| parse_data_size(clean))
        .or_else(|| parse_units(clean))
        .or_else(|| parse_unix_timestamp(clean))
        .or_else(|| parse_formula(clean))
}

fn has_cyrillic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn has_latin(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Minimal zero-dependency JSON string parser handling `\"`, `\\`, `\n`, `\uXXXX` & surrogates.
fn parse_json_string(bytes: &[u8], idx: &mut usize) -> Option<String> {
    if bytes.get(*idx) != Some(&b'"') {
        return None;
    }
    *idx += 1;
    let mut out = String::new();
    while *idx < bytes.len() {
        let b = bytes[*idx];
        *idx += 1;
        if b == b'"' {
            return Some(out);
        }
        if b == b'\\' {
            let esc = *bytes.get(*idx)?;
            *idx += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000C}'),
                b'u' => {
                    if *idx + 4 > bytes.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&bytes[*idx..*idx + 4]).ok()?;
                    let code = u16::from_str_radix(hex, 16).ok()?;
                    *idx += 4;
                    if (0xD800..=0xDBFF).contains(&code)
                        && bytes.get(*idx) == Some(&b'\\')
                        && bytes.get(*idx + 1) == Some(&b'u')
                        && *idx + 6 <= bytes.len()
                    {
                        let lo_hex = std::str::from_utf8(&bytes[*idx + 2..*idx + 6]).ok()?;
                        let lo = u16::from_str_radix(lo_hex, 16).ok()?;
                        *idx += 6;
                        let cp = 0x10000
                            + (((code - 0xD800) as u32) << 10)
                            + ((lo.saturating_sub(0xDC00)) as u32);
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    } else if let Some(ch) = char::from_u32(code as u32) {
                        out.push(ch);
                    }
                }
                _ => out.push(esc as char),
            }
        } else {
            let start = *idx - 1;
            // Copy UTF-8 rune verbatim
            let rem = std::str::from_utf8(&bytes[start..]).ok()?;
            let ch = rem.chars().next()?;
            out.push(ch);
            *idx = start + ch.len_utf8();
        }
    }
    None
}

fn skip_ws(bytes: &[u8], idx: &mut usize) {
    while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() {
        *idx += 1;
    }
}

fn skip_json_value(bytes: &[u8], idx: &mut usize) -> bool {
    skip_ws(bytes, idx);
    let Some(&b) = bytes.get(*idx) else {
        return false;
    };
    match b {
        b'"' => parse_json_string(bytes, idx).is_some(),
        b'[' => {
            *idx += 1;
            skip_ws(bytes, idx);
            if bytes.get(*idx) == Some(&b']') {
                *idx += 1;
                return true;
            }
            loop {
                if !skip_json_value(bytes, idx) {
                    return false;
                }
                skip_ws(bytes, idx);
                match bytes.get(*idx) {
                    Some(b',') => *idx += 1,
                    Some(b']') => {
                        *idx += 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
        b'{' => {
            *idx += 1;
            skip_ws(bytes, idx);
            if bytes.get(*idx) == Some(&b'}') {
                *idx += 1;
                return true;
            }
            loop {
                skip_ws(bytes, idx);
                if parse_json_string(bytes, idx).is_none() {
                    return false;
                }
                skip_ws(bytes, idx);
                if bytes.get(*idx) != Some(&b':') {
                    return false;
                }
                *idx += 1;
                if !skip_json_value(bytes, idx) {
                    return false;
                }
                skip_ws(bytes, idx);
                match bytes.get(*idx) {
                    Some(b',') => *idx += 1,
                    Some(b'}') => {
                        *idx += 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
        _ => {
            while *idx < bytes.len()
                && !matches!(bytes[*idx], b',' | b']' | b'}' | b' ' | b'\n' | b'\r' | b'\t')
            {
                *idx += 1;
            }
            true
        }
    }
}

/// Parses Google Translate `client=gtx` response array:
/// `root[0][*][0]` -> translated text, `root[1][0][1][0..3]` -> optional synonyms.
pub fn parse_gtx_translate_json(body: &str) -> Option<(String, Option<String>)> {
    let bytes = body.as_bytes();
    let mut idx = 0usize;
    skip_ws(bytes, &mut idx);
    if bytes.get(idx) != Some(&b'[') {
        return None;
    }
    idx += 1;
    skip_ws(bytes, &mut idx);

    // root[0]: array of sentence arrays [[translated, original, ...], ...]
    if bytes.get(idx) != Some(&b'[') {
        return None;
    }
    idx += 1;
    let mut translated = String::new();
    loop {
        skip_ws(bytes, &mut idx);
        if bytes.get(idx) == Some(&b']') {
            idx += 1;
            break;
        }
        if bytes.get(idx) == Some(&b'[') {
            idx += 1;
            skip_ws(bytes, &mut idx);
            if let Some(seg) = parse_json_string(bytes, &mut idx) {
                translated.push_str(&seg);
            }
            // Skip remaining elements in this sentence array
            loop {
                skip_ws(bytes, &mut idx);
                match bytes.get(idx) {
                    Some(b',') => {
                        idx += 1;
                        if !skip_json_value(bytes, &mut idx) {
                            break;
                        }
                    }
                    Some(b']') => {
                        idx += 1;
                        break;
                    }
                    _ => break,
                }
            }
        } else if !skip_json_value(bytes, &mut idx) {
            return None;
        }
        skip_ws(bytes, &mut idx);
        if bytes.get(idx) == Some(&b',') {
            idx += 1;
        }
    }

    if translated.trim().is_empty() {
        return None;
    }

    // Optional root[1]: dictionary array [[pos, [syn1, syn2, ...], ...], ...]
    let mut synonyms: Vec<String> = Vec::new();
    skip_ws(bytes, &mut idx);
    if bytes.get(idx) == Some(&b',') {
        idx += 1;
        skip_ws(bytes, &mut idx);
        if bytes.get(idx) == Some(&b'[') {
            idx += 1;
            skip_ws(bytes, &mut idx);
            if bytes.get(idx) == Some(&b'[') {
                idx += 1;
                skip_ws(bytes, &mut idx);
                // skip part-of-speech string
                let _ = skip_json_value(bytes, &mut idx);
                skip_ws(bytes, &mut idx);
                if bytes.get(idx) == Some(&b',') {
                    idx += 1;
                    skip_ws(bytes, &mut idx);
                    if bytes.get(idx) == Some(&b'[') {
                        idx += 1;
                        while synonyms.len() < 3 {
                            skip_ws(bytes, &mut idx);
                            if bytes.get(idx) == Some(&b']') {
                                break;
                            }
                            if let Some(syn) = parse_json_string(bytes, &mut idx) {
                                let st = syn.trim();
                                if !st.is_empty()
                                    && !st.eq_ignore_ascii_case(translated.trim())
                                {
                                    synonyms.push(st.to_string());
                                }
                            } else {
                                break;
                            }
                            skip_ws(bytes, &mut idx);
                            if bytes.get(idx) == Some(&b',') {
                                idx += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    let detail = if synonyms.is_empty() {
        None
    } else {
        Some(synonyms.join(", "))
    };
    Some((translated.trim().to_string(), detail))
}

fn winhttp_get(host: &str, path: &str) -> Option<String> {
    unsafe {
        let h_session = WinHttpOpen(
            w!("TaktLookup/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(h_session, 1500, 1500, 1800, 1800);

        let whost = wide_null(host);
        let h_connect = WinHttpConnect(h_session, PCWSTR(whost.as_ptr()), 443, 0);
        if h_connect.is_null() {
            let _ = WinHttpCloseHandle(h_session);
            return None;
        }

        let wpath = wide_null(path);
        let h_req = WinHttpOpenRequest(
            h_connect,
            w!("GET"),
            PCWSTR(wpath.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req.is_null() {
            let _ = WinHttpCloseHandle(h_connect);
            let _ = WinHttpCloseHandle(h_session);
            return None;
        }

        let ok_send = WinHttpSendRequest(h_req, None, None, 0, 0, 0).is_ok();
        let ok_recv = ok_send && WinHttpReceiveResponse(h_req, std::ptr::null_mut()).is_ok();
        let mut buf: Vec<u8> = Vec::with_capacity(2048);
        if ok_recv {
            while buf.len() < 32_768 {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(4096).min(32_768 - buf.len());
                let mut chunk = vec![0u8; to_read];
                let mut read: u32 = 0;
                if WinHttpReadData(
                    h_req,
                    chunk.as_mut_ptr() as *mut _,
                    to_read as u32,
                    &mut read,
                )
                .is_err()
                    || read == 0
                {
                    break;
                }
                buf.extend_from_slice(&chunk[..read as usize]);
            }
        }

        let _ = WinHttpCloseHandle(h_req);
        let _ = WinHttpCloseHandle(h_connect);
        let _ = WinHttpCloseHandle(h_session);

        if buf.is_empty() {
            None
        } else {
            String::from_utf8(buf).ok()
        }
    }
}

static TRANSLATE_CACHE: OnceLock<Mutex<HashMap<String, LookupCard>>> = OnceLock::new();
const TRANSLATE_CACHE_CAP: usize = 256;

fn translate_cache() -> &'static Mutex<HashMap<String, LookupCard>> {
    TRANSLATE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn detect_script(q: &str) -> Option<(&'static str, &'static str, &'static str)> {
    if has_cyrillic(q) {
        Some(("ru", "en", "RU \u{2192} EN"))
    } else if has_latin(q) {
        Some(("en", "ru", "EN \u{2192} RU"))
    } else {
        None
    }
}

/// Builds an instant placeholder card while online EN↔RU translation is fetched.
pub fn build_loading_card(raw: &str) -> Option<LookupCard> {
    let q = trim_query(raw);
    if q.is_empty() {
        return None;
    }
    let (_, _, badge) = detect_script(&q)?;
    Some(LookupCard {
        query: q.clone(),
        badge: badge.to_string(),
        headline: q,
        detail: "\u{041F}\u{0435}\u{0440}\u{0435}\u{0432}\u{043E}\u{0434}\u{2026}".to_string(),
        copy_value: String::new(),
        color_rgb: None,
    })
}

pub fn translate_en_ru_online(raw: &str) -> Option<LookupCard> {
    let q = raw.trim();
    if q.is_empty() {
        return None;
    }
    let (sl, tl, badge) = detect_script(q)?;
    let cache_key = format!("{sl}:{tl}:{}", q.to_lowercase());
    if let Some(hit) = translate_cache()
        .lock()
        .ok()
        .and_then(|g| g.get(&cache_key).cloned())
    {
        return Some(hit);
    }

    let path = format!(
        "/translate_a/single?client=gtx&sl={sl}&tl={tl}&dt=t&dt=bd&q={}",
        percent_encode(q)
    );
    let body = winhttp_get("translate.googleapis.com", &path)?;
    let (translated, syn) = parse_gtx_translate_json(&body)?;
    let detail = match syn {
        Some(s) => format!("Also: {s}"),
        None => format!("Source: {q}"),
    };
    let card = LookupCard {
        query: q.to_string(),
        badge: badge.to_string(),
        headline: translated.clone(),
        detail,
        copy_value: translated,
        color_rgb: None,
    };
    if let Ok(mut cache) = translate_cache().lock() {
        if cache.len() >= TRANSLATE_CACHE_CAP {
            cache.clear();
        }
        cache.insert(cache_key, card.clone());
    }
    Some(card)
}

/// Hybrid lookup: instant offline evaluator first, then zero-cookie EN↔RU translation.
pub fn lookup_text_hybrid(raw: &str) -> Option<LookupCard> {
    let clean = trim_query(raw);
    if clean.is_empty() {
        return None;
    }
    if let Some(card) = evaluate_offline_lookup(&clean) {
        return Some(card);
    }
    if let Some(card) = translate_en_ru_online(&clean) {
        return Some(card);
    }
    Some(LookupCard {
        query: clean.clone(),
        badge: "LOOKUP".to_string(),
        headline: clean.clone(),
        detail: "Offline \u{2014} translation unavailable".to_string(),
        copy_value: clean,
        color_rgb: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_lookup_parses_colors() {
        let c1 = evaluate_offline_lookup("#60a5fa").expect("hex6");
        assert_eq!(c1.badge, "COLOR");
        assert_eq!(c1.headline, "#60A5FA");
        assert_eq!(c1.color_rgb, Some((0x60, 0xA5, 0xFA)));
        assert!(c1.detail.contains("RGB(96, 165, 250)"));

        let c2 = evaluate_offline_lookup("#f0a").expect("hex3");
        assert_eq!(c2.headline, "#FF00AA");

        let c3 = evaluate_offline_lookup("rgb(24, 27, 33)").expect("rgb");
        assert_eq!(c3.headline, "#181B21");
        assert_eq!(c3.color_rgb, Some((24, 27, 33)));
    }

    #[test]
    fn offline_lookup_parses_data_units_currency_unix_and_math() {
        let data = evaluate_offline_lookup("2.5 GB").expect("data");
        assert_eq!(data.badge, "DATA");
        assert!(data.headline.contains("2 500 MB"));

        let temp = evaluate_offline_lookup("100 °C").expect("temp");
        assert_eq!(temp.badge, "UNIT");
        assert_eq!(temp.headline, "212 °F");

        let len = evaluate_offline_lookup("10 km").expect("km");
        assert!(len.headline.contains("6.21 mi"));

        let px = evaluate_offline_lookup("32px").expect("px");
        assert_eq!(px.headline, "2 rem");

        let fx = evaluate_offline_lookup("$49").expect("usd");
        assert!(fx.badge.starts_with("FX"));
        assert!(fx.detail.contains("offline ref"));

        let ts = evaluate_offline_lookup("1700000000").expect("unix");
        assert_eq!(ts.badge, "UNIX");
        assert!(ts.detail.contains("2023-11-14 22:13 UTC"));

        let math = evaluate_offline_lookup("(1920 * 1080) / 1000").expect("math");
        assert_eq!(math.badge, "CALC");
        assert_eq!(math.copy_value, "2073.6");
    }

    #[test]
    fn parses_gtx_translate_json_with_cyrillic_escapes_and_synonyms() {
        let sample = r#"[[["\u0438\u0434\u0435\u043c\u043f\u043e\u0442\u0435\u043d\u0442\u043d\u044b\u0439","idempotent",null,null,1]],[["adjective",["повторный","стабильный","неизменный"],null]]]"#;
        let (tr, syn) = parse_gtx_translate_json(sample).expect("parsed");
        assert_eq!(tr, "идемпотентный");
        assert_eq!(syn.as_deref(), Some("повторный, стабильный, неизменный"));

        assert!(parse_gtx_translate_json("not json").is_none());
        assert!(parse_gtx_translate_json("[[[]]]").is_none());
    }

    #[test]
    fn expands_compound_tokens_in_line() {
        assert_eq!(expand_compound_token_in_line("color: #60A5FA;", "60A5FA"), "#60A5FA");
        assert_eq!(expand_compound_token_in_line("size is 2.5 GB total", "2.5"), "2.5 GB");
        assert_eq!(expand_compound_token_in_line("price $49.99 now", "49"), "$49.99");
        assert_eq!(
            expand_compound_token_in_line("bg rgb(24, 27, 33) ok", "24"),
            "rgb(24, 27, 33)"
        );
    }

    #[test]
    fn build_loading_card_detects_script_and_skips_punctuation() {
        let en = build_loading_card("idempotent").expect("en card");
        assert_eq!(en.badge, "EN \u{2192} RU");
        assert!(en.copy_value.is_empty());

        let ru = build_loading_card("привет").expect("ru card");
        assert_eq!(ru.badge, "RU \u{2192} EN");
        assert!(ru.copy_value.is_empty());

        assert!(build_loading_card("...").is_none());
        assert!(build_loading_card("12345").is_none());
    }

    #[test]
    fn trim_query_strips_object_replacement_and_bullets() {
        assert_eq!(trim_query("\u{FFFC}"), "");
        assert_eq!(trim_query("• автопереключение "), "автопереключение");
        assert_eq!(trim_query("· idempotent\u{FFFC} —"), "idempotent");
    }

    #[test]
    fn expands_backward_from_unit_to_number() {
        assert_eq!(expand_compound_token_in_line("size 2.5 GB ok", "GB"), "2.5 GB");
        assert_eq!(expand_compound_token_in_line("temp 25 °C!", "°C"), "25 °C");
    }

    #[test]
    fn extract_word_at_ratio_picks_word_near_cursor() {
        let line = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
        assert_eq!(extract_word_at_ratio(line, 0.02).as_deref(), Some("alpha"));
        assert_eq!(extract_word_at_ratio(line, 0.50).as_deref(), Some("epsilon"));
        assert_eq!(extract_word_at_ratio(line, 0.96).as_deref(), Some("kappa"));
    }
}

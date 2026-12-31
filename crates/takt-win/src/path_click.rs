//! `Alt + Click` on any local filesystem path under the cursor -> open folder immediately in Arke.

use std::path::{Path, PathBuf};
use std::process::Command;

use takt_core::expand_env_vars;
use windows::core::Interface;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationValuePattern, TextUnit_Line, TextUnit_Paragraph, UIA_HyperlinkControlTypeId,
    UIA_TextPatternId, UIA_ValuePatternId,
};

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_wrapped_text(raw: &str) -> String {
    // Join soft wraps occurring right after '\', '/', or '-' across newlines (common in chat/IDE blocks)
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if (ch == '\r' || ch == '\n') && !out.is_empty() {
            let prev = out.chars().last().unwrap_or(' ');
            // Skip consecutive CR/LF and leading spaces on the next line
            let mut j = i;
            while j < chars.len() && matches!(chars[j], '\r' | '\n' | ' ' | '\t') {
                j += 1;
            }
            if matches!(prev, '\\' | '/' | '-') {
                i = j;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn trim_trailing_punct(s: &str) -> &str {
    s.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | ')' | ']' | '}' | '\'' | '"' | '`' | '>' | '—' | '–' | '!' | '?'
        )
    })
}

fn is_drive_root(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn strip_line_col_suffix(s: &str) -> &str {
    // Strip explicit #L123 or #L12-L34
    let no_hash = if let Some(pos) = s.find('#') {
        let frag = &s[pos + 1..];
        if frag.starts_with('L') || frag.starts_with('l') {
            &s[..pos]
        } else {
            s
        }
    } else {
        s
    };
    // Strip trailing :line or :line:col (never touching the drive letter colon at index 1)
    let mut cur = no_hash;
    for _ in 0..2 {
        if let Some(pos) = cur.rfind(':') {
            if pos > 2 && cur[pos + 1..].chars().all(|c| c.is_ascii_digit()) && !cur[pos + 1..].is_empty() {
                cur = &cur[..pos];
                continue;
            }
        }
        break;
    }
    cur
}

fn normalize_candidate_to_dir(p: PathBuf, allow_root: bool) -> Option<PathBuf> {
    let raw = p.to_string_lossy();
    let mut cleaned = raw.trim().to_string();
    while cleaned.len() > 3 && (cleaned.ends_with('\\') || cleaned.ends_with('/')) {
        cleaned.pop();
        cleaned = cleaned.trim_end().to_string();
    }
    if cleaned.len() < 3 {
        return None;
    }
    if is_drive_root(&cleaned) && !allow_root {
        return None;
    }
    let clean_path = PathBuf::from(&cleaned);
    if !clean_path.exists() {
        return None;
    }
    if clean_path.is_dir() {
        Some(clean_path)
    } else {
        clean_path.parent().map(|d| d.to_path_buf())
    }
}

fn try_prefixes_as_existing_dir(cand: &str, allow_root: bool) -> Option<PathBuf> {
    let trimmed = trim_trailing_punct(cand.trim());
    if trimmed.len() < 3 {
        return None;
    }
    let normalized = strip_line_col_suffix(trimmed).replace('/', "\\");
    if let Some(dir) = normalize_candidate_to_dir(PathBuf::from(&normalized), allow_root) {
        return Some(dir);
    }

    // Progressively trim trailing prose words (spaces) ONLY — NEVER climb up parent directories on missing paths!
    let mut cur = normalized.as_str();
    while let Some(pos) = cur.rfind(' ') {
        cur = strip_line_col_suffix(trim_trailing_punct(cur[..pos].trim()));
        if cur.len() < 3 || is_drive_root(cur) {
            break;
        }
        if let Some(dir) = normalize_candidate_to_dir(PathBuf::from(cur), false) {
            return Some(dir);
        }
    }
    None
}

fn pick_more_specific(best: &mut Option<PathBuf>, cand: Option<PathBuf>) {
    if let Some(c) = cand {
        let replace = match best {
            None => true,
            Some(prev) => c.as_os_str().len() > prev.as_os_str().len(),
        };
        if replace {
            *best = Some(c);
        }
    }
}

/// Extract an existing local directory (or parent directory of an existing file) from arbitrary UI text.
/// Handles `file:///`, env vars (`%USERPROFILE%`), `~/`, wrapped lines after `-`/`\`, and Russian prose.
/// Always picks the most specific (longest) match and never climbs to parent folders on missing paths.
pub fn extract_existing_path(raw: &str) -> Option<PathBuf> {
    let joined = normalize_wrapped_text(raw);
    let expanded = expand_env_vars(&joined);
    let allow_root = is_drive_root(expanded.trim());
    let mut best: Option<PathBuf> = None;

    // 1. file:///C:/... URIs
    let lower = expanded.to_ascii_lowercase();
    if let Some(pos) = lower.find("file:///") {
        let rest = &expanded[pos + 8..];
        let end = rest
            .find(|c: char| matches!(c, '\r' | '\n' | '"' | '\'' | '`' | '>' | ')'))
            .unwrap_or(rest.len());
        let decoded = percent_decode(&rest[..end]);
        pick_more_specific(&mut best, try_prefixes_as_existing_dir(&decoded, false));
    }

    // 2. Leading ~/ home path
    if let Some(home) = std::env::var_os("USERPROFILE").map(|h| h.to_string_lossy().into_owned()) {
        for needle in ["~/", "~\\"] {
            if let Some(pos) = expanded.find(needle) {
                let tail = &expanded[pos + 2..];
                let end = tail.find(|c: char| matches!(c, '\r' | '\n' | '"' | '\'' | '`')).unwrap_or(tail.len());
                let full = format!("{home}\\{}", &tail[..end]);
                pick_more_specific(&mut best, try_prefixes_as_existing_dir(&full, false));
            }
        }
    }

    // 3. Windows drive-letter paths (C:\... or C:/...)
    let bytes = expanded.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let is_drive = bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/');
        let prev_ok = i == 0
            || !expanded[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if is_drive && prev_ok {
            let slice = &expanded[i..];
            let end = slice
                .find(|c: char| matches!(c, '\r' | '\n' | '"' | '\'' | '`' | '<' | '>' | '|'))
                .unwrap_or(slice.len());
            pick_more_specific(&mut best, try_prefixes_as_existing_dir(&slice[..end], allow_root));
        }
        // Advance to next char boundary safely for UTF-8 Russian text
        let step = expanded[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += step;
    }

    // 4. UNC paths (\\server\share\...)
    if let Some(pos) = expanded.find(r"\\") {
        let slice = &expanded[pos..];
        let end = slice
            .find(|c: char| matches!(c, '\r' | '\n' | '"' | '\'' | '`' | '<' | '>' | '|'))
            .unwrap_or(slice.len());
        pick_more_specific(&mut best, try_prefixes_as_existing_dir(&slice[..end], false));
    }

    best
}

fn looks_like_web_url(s: &str) -> bool {
    let low = s.trim().to_ascii_lowercase();
    low.starts_with("http://") || low.starts_with("https://") || low.starts_with("www.")
}

fn collect_element_candidates(el: &IUIAutomationElement, pt: POINT, out: &mut Vec<String>) {
    unsafe {
        if let Ok(name) = el.CurrentName() {
            let s = name.to_string();
            if !s.trim().is_empty() {
                out.push(s);
            }
        }
        if let Ok(vp_obj) = el.GetCurrentPattern(UIA_ValuePatternId) {
            if let Ok(vp) = vp_obj.cast::<IUIAutomationValuePattern>() {
                if let Ok(val) = vp.CurrentValue() {
                    let s = val.to_string();
                    if !s.trim().is_empty() {
                        out.push(s);
                    }
                }
            }
        }
        if let Ok(tp_obj) = el.GetCurrentPattern(UIA_TextPatternId) {
            if let Ok(tp) = tp_obj.cast::<IUIAutomationTextPattern>() {
                if let Ok(range) = tp.RangeFromPoint(pt) {
                    for unit in [TextUnit_Line, TextUnit_Paragraph] {
                        if let Ok(cloned) = range.Clone() {
                            if cloned.ExpandToEnclosingUnit(unit).is_ok() {
                                if let Ok(txt) = cloned.GetText(512) {
                                    let s = txt.to_string();
                                    if !s.trim().is_empty() {
                                        out.push(s);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Inspects the UI Automation element under screen coordinate `(x, y)` and returns
/// an existing local folder (or parent folder of an existing file) if one is present.
pub fn resolve_path_at_point(x: i32, y: i32, skip_if_web_link: bool) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = (|| -> Option<PathBuf> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let pt = POINT { x, y };
            let el = uia.ElementFromPoint(pt).ok()?;

            if skip_if_web_link {
                if let Ok(ct) = el.CurrentControlType() {
                    if ct == UIA_HyperlinkControlTypeId {
                        let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                        let val = el
                            .GetCurrentPattern(UIA_ValuePatternId)
                            .ok()
                            .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
                            .and_then(|vp| vp.CurrentValue().ok())
                            .map(|b| b.to_string())
                            .unwrap_or_default();
                        if looks_like_web_url(&val) || looks_like_web_url(&name) {
                            return None;
                        }
                    }
                }
            }

            let mut candidates = Vec::with_capacity(8);
            collect_element_candidates(&el, pt, &mut candidates);

            // Check up to 2 ancestor elements (e.g., clicking a wrapped child span inside <code>)
            if let Ok(walker) = uia.ControlViewWalker() {
                let mut cur = el;
                for _ in 0..2 {
                    match walker.GetParentElement(&cur) {
                        Ok(parent) => {
                            if let Ok(name) = parent.CurrentName() {
                                let s = name.to_string();
                                if !s.trim().is_empty() && s.len() <= 1024 {
                                    candidates.push(s);
                                }
                            }
                            if let Ok(tp_obj) = parent.GetCurrentPattern(UIA_TextPatternId) {
                                if let Ok(tp) = tp_obj.cast::<IUIAutomationTextPattern>() {
                                    if let Ok(range) = tp.RangeFromPoint(pt) {
                                        if range.ExpandToEnclosingUnit(TextUnit_Line).is_ok() {
                                            if let Ok(txt) = range.GetText(512) {
                                                let s = txt.to_string();
                                                if !s.trim().is_empty() {
                                                    candidates.push(s);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            cur = parent;
                        }
                        Err(_) => break,
                    }
                }
            }

            let mut best: Option<PathBuf> = None;
            for cand in candidates {
                pick_more_specific(&mut best, extract_existing_path(&cand));
            }
            best
        })();
        // All COM interfaces dropped inside closure before CoUninitialize()
        CoUninitialize();
        result
    }
}

/// Opens `dir` in Arke (configured `win_e_target`), falling back to Explorer if Arke is missing.
pub fn open_folder_in_arke(dir: &Path, win_e_target: &str) -> bool {
    let target = expand_env_vars(win_e_target);
    if !target.trim().is_empty() && Path::new(&target).exists() {
        if Command::new(&target).arg(dir).spawn().is_ok() {
            return true;
        }
    }
    let fallback = expand_env_vars(r"%LOCALAPPDATA%\Programs\Arke\arke.exe");
    if Path::new(&fallback).exists() && Command::new(&fallback).arg(dir).spawn().is_ok() {
        return true;
    }
    Command::new("explorer.exe").arg(dir).spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn extracts_wrapped_folder_from_prose() {
        let base = std::env::temp_dir().join(format!("takt_path_wrap_{}", std::process::id()));
        let nested = base.join("Replica-projects").join("stockpilot").join("docs");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&nested).unwrap();

        let wrapped = format!(
            "• Папка: {}Replica-\nprojects\\stockpilot\\docs\\ — готово",
            base.to_string_lossy().to_string() + "\\"
        );
        let found = extract_existing_path(&wrapped).expect("should match wrapped path");
        assert_eq!(found, nested);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extracts_trailing_slash_and_file_parent() {
        let base = std::env::temp_dir().join(format!("takt_path_file_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("notes.md");
        fs::write(&file, "hi").unwrap();

        let with_slash = format!("{}\\", base.display());
        assert_eq!(extract_existing_path(&with_slash), Some(base.clone()));
        assert_eq!(extract_existing_path(&file.to_string_lossy()), Some(base.clone()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extracts_file_uri_with_cyrillic_and_spaces() {
        let base = std::env::temp_dir().join(format!("takt_uri_{}", std::process::id()));
        let dir = base.join("Мой Путь");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&dir).unwrap();

        // "Мой Путь" UTF-8 percent-encoded
        let uri = format!(
            "file:///{}/%D0%9C%D0%BE%D0%B9%20%D0%9F%D1%83%D1%82%D1%8C#L10",
            base.to_string_lossy().replace('\\', "/")
        );
        assert_eq!(extract_existing_path(&uri), Some(dir));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn nonexistent_path_returns_none() {
        assert_eq!(extract_existing_path(r"Z:\definitely\does\not\exist_99999"), None);
        assert_eq!(extract_existing_path(r"C:\Users\Demo\NoSuchFolder_12345"), None);
        assert_eq!(extract_existing_path("просто текст без пути (C:\\...)"), None);
        assert_eq!(extract_existing_path("просто текст без пути"), None);
    }

    #[test]
    fn extracts_forward_slash_downloads_not_bare_drive() {
        let base = std::env::temp_dir().join(format!("takt_fwd_{}", std::process::id()));
        let sub = base.join("Downloads");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&sub).unwrap();

        let text = format!("7. С прямыми слэшами /:\n{}", sub.to_string_lossy().replace('\\', "/"));
        assert_eq!(extract_existing_path(&text), Some(sub));

        let _ = fs::remove_dir_all(&base);
    }
}

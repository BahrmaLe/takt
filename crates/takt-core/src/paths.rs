use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogTarget {
    pub dir: String,
    pub names: String,
    pub source: &'static str,
}

fn strip_surrounding_quotes(s: &str) -> &str {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

pub fn normalize_copied_paths(raw: &str, as_wsl: bool) -> String {
    let mut out = Vec::new();
    for line in raw.replace("\r\n", "\n").lines() {
        let trimmed = strip_surrounding_quotes(line.trim());
        if trimmed.is_empty() {
            continue;
        }
        if as_wsl {
            let low = trimmed.to_ascii_lowercase();
            if let Some(after) = low
                .strip_prefix(r"\\wsl.localhost\")
                .or_else(|| low.strip_prefix(r"\\wsl$\"))
            {
                let orig_after = &trimmed[trimmed.len() - after.len()..];
                let rest = orig_after
                    .split_once('\\')
                    .map(|(_, r)| r)
                    .unwrap_or("");
                let mut posix = rest.replace('\\', "/");
                if !posix.starts_with('/') {
                    posix.insert(0, '/');
                }
                out.push(posix);
            } else {
                let bytes = trimmed.as_bytes();
                if bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && bytes[2] == b'\\'
                {
                    let drive = (bytes[0] as char).to_ascii_lowercase();
                    let rest = trimmed[3..].replace('\\', "/");
                    out.push(format!("/mnt/{drive}/{rest}"));
                } else {
                    out.push(trimmed.replace('\\', "/"));
                }
            }
        } else {
            out.push(trimmed.to_string());
        }
    }
    out.join("\r\n")
}

pub fn clean_path_token(raw_line: &str) -> String {
    let item = strip_surrounding_quotes(raw_line.trim());
    if item.is_empty() {
        return String::new();
    }
    if let Some(after_mnt) = item.strip_prefix("/mnt/") {
        let mut chars = after_mnt.chars();
        if let (Some(drive), Some('/')) = (chars.next(), chars.next()) {
            if drive.is_ascii_alphabetic() {
                let rest: String = chars.collect();
                return format!("{}:\\{}", drive.to_ascii_uppercase(), rest.replace('/', "\\"));
            }
        }
    }
    item.to_string()
}

pub fn parse_arke_last_folder_from_json(raw_json: &str) -> Option<String> {
    let idx = raw_json.find("\"session_windows\"")?;
    let tail = &raw_json[idx..];
    let p_idx = tail.find("\"panes\"")?;
    let after_panes = &tail[p_idx + 7..];
    let arr_start = after_panes.find('[')?;
    let after_arr = &after_panes[arr_start + 1..];
    let q1 = after_arr.find('"')?;
    let rest = &after_arr[q1 + 1..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            break;
        }
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '/' => out.push('/'),
                    other => out.push(other),
                }
            }
        } else {
            out.push(c);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn parse_dialog_target(
    raw_clip: &str,
    arke_last_dir: Option<&str>,
    exists: impl Fn(&Path) -> bool,
    is_dir: impl Fn(&Path) -> bool,
) -> Option<DialogTarget> {
    let mut valid_paths = Vec::new();
    for line in raw_clip.replace("\r\n", "\n").lines() {
        let token = clean_path_token(line);
        if !token.is_empty() && exists(Path::new(&token)) {
            valid_paths.push(token);
        }
    }

    if valid_paths.is_empty() {
        let dir = arke_last_dir?.trim();
        if !dir.is_empty() && is_dir(Path::new(dir)) {
            return Some(DialogTarget {
                dir: dir.trim_end_matches('\\').to_string(),
                names: String::new(),
                source: "Arke",
            });
        }
        return None;
    }

    let first = Path::new(&valid_paths[0]);
    if is_dir(first) {
        return Some(DialogTarget {
            dir: valid_paths[0].trim_end_matches('\\').to_string(),
            names: String::new(),
            source: "Папка",
        });
    }

    let first_dir = first.parent()?.to_string_lossy().to_string();
    let first_name = first.file_name()?.to_string_lossy().to_string();
    if valid_paths.len() == 1 {
        return Some(DialogTarget {
            dir: first_dir,
            names: first_name,
            source: "Файл",
        });
    }

    let mut quoted = Vec::new();
    for p in &valid_paths {
        let path = Path::new(p);
        if is_dir(path) {
            continue;
        }
        if let (Some(fd), Some(fn_)) = (path.parent(), path.file_name()) {
            if fd.to_string_lossy().eq_ignore_ascii_case(&first_dir) {
                quoted.push(format!("\"{}\"", fn_.to_string_lossy()));
            }
        }
    }

    let names = if quoted.len() > 1 {
        quoted.join(" ")
    } else {
        first_name
    };
    Some(DialogTarget {
        dir: first_dir,
        names,
        source: "Файлы",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_windows_and_wsl_paths() {
        assert_eq!(
            normalize_copied_paths("\"C:\\Users\\Demo\\file.txt\"", false),
            r"C:\Users\Demo\file.txt"
        );
        assert_eq!(
            normalize_copied_paths(r"C:\Users\Demo\file.txt", true),
            "/mnt/c/Users/Demo/file.txt"
        );
        assert_eq!(
            normalize_copied_paths(r"\\wsl.localhost\Ubuntu\home\dev\app", true),
            "/home/dev/app"
        );
        assert_eq!(
            clean_path_token("/mnt/d/Projects/demo.rs"),
            r"D:\Projects\demo.rs"
        );
    }

    #[test]
    fn extracts_arke_last_folder() {
        let json = r#"{"session_windows":[{"panes":["C:\\Notes\\Vault","D:\\Temp"]}]}"#;
        assert_eq!(
            parse_arke_last_folder_from_json(json).as_deref(),
            Some(r"C:\Notes\Vault")
        );
    }

    #[test]
    fn parses_single_multi_and_arke_dialog_targets() {
        let single = parse_dialog_target(
            r"C:\Shots\a.png",
            None,
            |p| p.to_string_lossy() == r"C:\Shots\a.png",
            |_| false,
        )
        .unwrap();
        assert_eq!(single.dir, r"C:\Shots");
        assert_eq!(single.names, "a.png");

        let multi = parse_dialog_target(
            "\"C:\\Shots\\a.png\"\n\"C:\\Shots\\b.png\"",
            None,
            |_| true,
            |_| false,
        )
        .unwrap();
        assert_eq!(multi.names, "\"a.png\" \"b.png\"");

        let fallback = parse_dialog_target(
            "not a real path",
            Some(r"C:\Notes"),
            |_| false,
            |p| p.to_string_lossy() == r"C:\Notes",
        )
        .unwrap();
        assert_eq!(fallback.source, "Arke");
        assert_eq!(fallback.dir, r"C:\Notes");
    }
}

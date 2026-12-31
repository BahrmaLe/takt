use crate::config::takt_data_dir;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct ExceptionStore {
    words: HashSet<String>,
    path: PathBuf,
}

pub fn exceptions_path() -> PathBuf {
    takt_data_dir().join("exceptions.txt")
}

impl ExceptionStore {
    pub fn load_default() -> Self {
        Self::load_from(&exceptions_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut words = HashSet::new();
        if let Ok(raw) = fs::read_to_string(path) {
            for line in raw.lines() {
                let w = line.trim().to_lowercase();
                if !w.is_empty() && !w.starts_with('#') {
                    words.insert(w);
                }
            }
        }
        Self {
            words,
            path: path.to_path_buf(),
        }
    }

    pub fn contains(&self, word: &str) -> bool {
        self.words.contains(&word.trim().to_lowercase())
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn add_and_save(&mut self, word: &str) -> bool {
        let key = word.trim().to_lowercase();
        if key.is_empty() || !self.words.insert(key) {
            return false;
        }
        let _ = self.save();
        true
    }

    pub fn save(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
        }
        let mut sorted: Vec<&str> = self.words.iter().map(|s| s.as_str()).collect();
        sorted.sort_unstable();
        let body = sorted.join("\n");
        fs::write(&self.path, body).map_err(|e| format!("write exceptions: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_matches_case_insensitive() {
        let tmp = std::env::temp_dir().join(format!("takt_exc_{}.txt", std::process::id()));
        let mut st = ExceptionStore::load_from(&tmp);
        assert!(st.add_and_save("MyTerm"));
        assert!(!st.add_and_save("myterm"));
        assert!(st.contains("MYTERM"));

        let reloaded = ExceptionStore::load_from(&tmp);
        assert!(reloaded.contains("myterm"));
        assert_eq!(reloaded.len(), 1);
        let _ = fs::remove_file(&tmp);
    }
}

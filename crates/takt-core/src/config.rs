use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaktConfig {
    pub layout: LayoutConfig,
    pub macos_keys: MacosKeysConfig,
    pub files: FilesConfig,
    pub guards: GuardsConfig,
    pub hotstrings: HotstringsConfig,
    pub touchpad: TouchpadConfig,
    pub focus_dimmer: FocusDimmerConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FocusDimmerConfig {
    pub enabled: bool,
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TouchpadConfig {
    pub enabled: bool,
    pub natural_direction: bool,
    pub swipe_threshold: f32,
    pub step_distance: f32,
    pub wrap_around: bool,
    pub include_minimized: bool,
    pub show_hud: bool,
    pub hud_duration_ms: u32,
    pub swipe_sound: bool,
    pub lookup_on_3f_tap: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutConfig {
    pub auto_switch: bool,
    pub min_word_len: usize,
    pub sound_enabled: bool,
    pub sound_switch_path: String,
    pub sound_action_path: String,
    pub toast_enabled: bool,
    pub toast_position: String,
    pub double_lshift_ms: u64,
    pub fix_capslock_inversion: bool,
    pub remember_app_layout: bool,
    pub app_default_layouts: HashMap<String, String>,
    pub exclude_exes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacosKeysConfig {
    pub enabled: bool,
    pub protect_from_close: Vec<String>,
    pub browser_alt_click: bool,
    pub telegram_alt_enter: bool,
    pub stress_mark_alt_quote: bool,
    pub alt_arrows_nav: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesConfig {
    pub win_e_target: String,
    pub win_shift_e_explorer: bool,
    pub smart_dialog_jump: bool,
    pub path_copy_shortcuts: bool,
    pub alt_click_open_path: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuardsConfig {
    pub block_myasus_f12: bool,
    pub hot_corner_quicknote: bool,
    pub quicknote_exe: String,
    pub hot_corner_dwell_ms: u64,
    pub hot_corner_tote: bool,
    pub tote_dirs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HotstringRule {
    pub trigger: String,
    pub replacement: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotstringsConfig {
    pub rules: Vec<HotstringRule>,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            auto_switch: true,
            min_word_len: 3,
            sound_enabled: true,
            sound_switch_path: String::new(),
            sound_action_path: String::new(),
            toast_enabled: true,
            toast_position: "top-center".to_string(),
            double_lshift_ms: 420,
            fix_capslock_inversion: true,
            remember_app_layout: true,
            app_default_layouts: HashMap::new(),
            exclude_exes: vec![
                "WindowsTerminal.exe".to_string(),
                "cmd.exe".to_string(),
                "powershell.exe".to_string(),
                "pwsh.exe".to_string(),
                "Code.exe".to_string(),
                "Antigravity IDE.exe".to_string(),
                "luch.exe".to_string(),
                "KeePass.exe".to_string(),
                "1Password.exe".to_string(),
                "Bitwarden.exe".to_string(),
                "mstsc.exe".to_string(),
            ],
        }
    }
}

impl Default for MacosKeysConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            protect_from_close: vec!["Hiddify.exe".to_string()],
            browser_alt_click: true,
            telegram_alt_enter: true,
            stress_mark_alt_quote: true,
            alt_arrows_nav: true,
        }
    }
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self {
            win_e_target: r"%LOCALAPPDATA%\Programs\Arke\arke.exe".to_string(),
            win_shift_e_explorer: true,
            smart_dialog_jump: true,
            path_copy_shortcuts: true,
            alt_click_open_path: true,
        }
    }
}

impl Default for GuardsConfig {
    fn default() -> Self {
        Self {
            block_myasus_f12: true,
            hot_corner_quicknote: true,
            quicknote_exe: r"%LOCALAPPDATA%\QuickNoteGlass\QuickNoteGlass.exe".to_string(),
            hot_corner_dwell_ms: 210,
            hot_corner_tote: true,
            tote_dirs: vec![
                r"%USERPROFILE%\Pictures\Kadr".to_string(),
                r"%USERPROFILE%\Downloads".to_string(),
            ],
        }
    }
}

impl Default for HotstringsConfig {
    fn default() -> Self {
        Self { rules: Vec::new() }
    }
}

impl Default for FocusDimmerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            opacity: 0.34,
        }
    }
}

impl Default for TouchpadConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            natural_direction: true,
            swipe_threshold: 0.085,
            step_distance: 0.11,
            wrap_around: true,
            include_minimized: false,
            show_hud: false,
            hud_duration_ms: 850,
            swipe_sound: false,
            lookup_on_3f_tap: true,
        }
    }
}

impl Default for TaktConfig {
    fn default() -> Self {
        Self {
            layout: LayoutConfig::default(),
            macos_keys: MacosKeysConfig::default(),
            files: FilesConfig::default(),
            guards: GuardsConfig::default(),
            hotstrings: HotstringsConfig::default(),
            touchpad: TouchpadConfig::default(),
            focus_dimmer: FocusDimmerConfig::default(),
        }
    }
}

pub fn takt_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("Takt");
    }
    PathBuf::from("Takt")
}

pub fn config_path() -> PathBuf {
    takt_data_dir().join("config.toml")
}

pub fn expand_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            if !var.is_empty() {
                if let Ok(val) = std::env::var(var) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(var);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

impl TaktConfig {
    pub fn sanitize(&mut self) {
        self.layout.min_word_len = self.layout.min_word_len.clamp(2, 10);
        self.layout.double_lshift_ms = self.layout.double_lshift_ms.clamp(160, 700);
        self.guards.hot_corner_dwell_ms = self.guards.hot_corner_dwell_ms.clamp(70, 1000);
        self.touchpad.swipe_threshold = self.touchpad.swipe_threshold.clamp(0.04, 0.30);
        self.touchpad.step_distance = self.touchpad.step_distance.clamp(0.05, 0.35);
        self.touchpad.hud_duration_ms = self.touchpad.hud_duration_ms.clamp(250, 3000);
        self.focus_dimmer.opacity = self.focus_dimmer.opacity.clamp(0.05, 0.65);
    }

    pub fn parse_toml_or_default(raw: &str) -> Self {
        match toml::from_str::<TaktConfig>(raw) {
            Ok(mut cfg) => {
                cfg.sanitize();
                cfg
            }
            Err(_) => Self::default(),
        }
    }

    pub fn load_or_create_default() -> Self {
        Self::load_or_create_at(&config_path())
    }

    pub fn load_or_create_at(path: &Path) -> Self {
        if let Ok(raw) = fs::read_to_string(path) {
            return Self::parse_toml_or_default(&raw);
        }
        let cfg = Self::default();
        let _ = cfg.save_at(path);
        cfg
    }

    pub fn save_default(&self) -> Result<(), String> {
        self.save_at(&config_path())
    }

    pub fn save_at(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
        }
        let encoded = toml::to_string_pretty(self).map_err(|e| format!("serialize: {e}"))?;
        fs::write(path, encoded).map_err(|e| format!("write config: {e}"))
    }

    pub fn is_excluded_exe(&self, exe_name: &str) -> bool {
        self.layout
            .exclude_exes
            .iter()
            .any(|e| e.eq_ignore_ascii_case(exe_name))
    }

    pub fn is_protected_from_close(&self, exe_name: &str) -> bool {
        self.macos_keys
            .protect_from_close
            .iter()
            .any(|e| e.eq_ignore_ascii_case(exe_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip_toml() {
        let mut cfg = TaktConfig::default();
        cfg.layout.auto_switch = false;
        cfg.layout.min_word_len = 4;
        let encoded = toml::to_string_pretty(&cfg).expect("serialize");
        let decoded = TaktConfig::parse_toml_or_default(&encoded);
        assert_eq!(decoded, cfg);
    }

    #[test]
    fn invalid_toml_falls_back_cleanly() {
        let decoded = TaktConfig::parse_toml_or_default("[[[invalid");
        assert_eq!(decoded, TaktConfig::default());
    }

    #[test]
    fn sanitize_clamps_bounds() {
        let cfg = TaktConfig::parse_toml_or_default(
            "[layout]\nmin_word_len = 0\ndouble_lshift_ms = 5000\n[guards]\nhot_corner_dwell_ms = 5\n[touchpad]\nswipe_threshold = 0.001\nstep_distance = 5.0\nhud_duration_ms = 10\n[focus_dimmer]\nopacity = 0.99\n",
        );
        assert_eq!(cfg.layout.min_word_len, 2);
        assert_eq!(cfg.layout.double_lshift_ms, 700);
        assert_eq!(cfg.guards.hot_corner_dwell_ms, 70);
        assert!((cfg.touchpad.swipe_threshold - 0.04).abs() < 1e-6);
        assert!((cfg.touchpad.step_distance - 0.35).abs() < 1e-6);
        assert_eq!(cfg.touchpad.hud_duration_ms, 250);
        assert!((cfg.focus_dimmer.opacity - 0.65).abs() < 1e-6);

        let low = TaktConfig::parse_toml_or_default("[focus_dimmer]\nopacity = 0.0\n");
        assert!((low.focus_dimmer.opacity - 0.05).abs() < 1e-6);
    }

    #[test]
    fn touchpad_config_defaults_on_legacy_toml() {
        let cfg = TaktConfig::parse_toml_or_default("[layout]\nauto_switch = true\n");
        assert_eq!(cfg.touchpad, TouchpadConfig::default());
        assert!(cfg.touchpad.enabled);
        assert!(cfg.touchpad.natural_direction);
        assert!(cfg.touchpad.lookup_on_3f_tap);
        assert!(!cfg.touchpad.show_hud);
        assert!(!cfg.touchpad.swipe_sound);
        assert!(cfg.focus_dimmer.enabled);
        assert!((cfg.focus_dimmer.opacity - 0.34).abs() < 1e-6);
        assert!(cfg.guards.hot_corner_tote);
        assert_eq!(cfg.guards.tote_dirs.len(), 2);
    }

    #[test]
    fn expands_env_vars_cleanly() {
        std::env::set_var("TAKT_TEST_VAR", r"C:\Apps");
        assert_eq!(
            expand_env_vars(r"%TAKT_TEST_VAR%\Takt\takt.exe"),
            r"C:\Apps\Takt\takt.exe"
        );
        assert_eq!(
            expand_env_vars(r"%NO_SUCH_TAKT_VAR%\x"),
            r"%NO_SUCH_TAKT_VAR%\x"
        );
        std::env::remove_var("TAKT_TEST_VAR");
    }

    #[test]
    fn default_exclusions_and_hotstrings_clean() {
        let cfg = TaktConfig::default();
        assert!(cfg.is_excluded_exe("windowsterminal.exe"));
        assert!(cfg.is_excluded_exe("luch.exe"));
        assert!(cfg.is_protected_from_close("hiddify.exe"));
        assert!(cfg.hotstrings.rules.is_empty());
    }
}

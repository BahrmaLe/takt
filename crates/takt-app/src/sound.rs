use crate::log::log_line;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_FILENAME, SND_MEMORY, SND_NODEFAULT,
};

static SOUND_ENABLED: AtomicBool = AtomicBool::new(true);

static SWITCH_WAV: &[u8] = include_bytes!("../assets/switch.wav");
static TICK_WAV: &[u8] = include_bytes!("../assets/tick.wav");

#[derive(Default)]
struct CustomSounds {
    switch_cue: Option<Arc<Vec<u8>>>,
    action: Option<Arc<Vec<u8>>>,
}

static CUSTOM: OnceLock<Mutex<CustomSounds>> = OnceLock::new();
static ACTIVE_BUF: OnceLock<Mutex<Option<Arc<Vec<u8>>>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundCue {
    Switch,
    Undo,
    Action,
}

pub fn set_enabled(enabled: bool) {
    SOUND_ENABLED.store(enabled, Ordering::SeqCst);
}

fn load_valid_wav_bytes(path_str: &str) -> Option<Arc<Vec<u8>>> {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let meta = fs::metadata(path).ok()?;
    if meta.len() < 45 || meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    Some(Arc::new(bytes))
}

pub fn configure_custom_paths(switch_path: &str, action_path: &str) {
    let slot = CUSTOM.get_or_init(|| Mutex::new(CustomSounds::default()));
    if let Ok(mut g) = slot.lock() {
        g.switch_cue = load_valid_wav_bytes(switch_path);
        g.action = load_valid_wav_bytes(action_path);
    }
}

fn custom_for(cue: SoundCue) -> Option<Arc<Vec<u8>>> {
    let slot = CUSTOM.get()?;
    let g = slot.lock().ok()?;
    match cue {
        SoundCue::Switch => g.switch_cue.clone(),
        SoundCue::Undo | SoundCue::Action => g.action.clone().or_else(|| g.switch_cue.clone()),
    }
}

fn win_media_path(filename: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("Media").join(filename)
}

fn play_win_media(filename: &str) -> bool {
    let path = win_media_path(filename);
    if !path.exists() {
        return false;
    }
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        PlaySoundW(
            PCWSTR(wide.as_ptr()),
            None,
            SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
        )
        .as_bool()
    }
}

fn cue_wav(cue: SoundCue) -> &'static [u8] {
    match cue {
        SoundCue::Switch | SoundCue::Undo => SWITCH_WAV,
        SoundCue::Action => TICK_WAV,
    }
}

pub fn play(cue: SoundCue) {
    if !SOUND_ENABLED.load(Ordering::SeqCst) {
        return;
    }
    let (src, ok) = if let Some(arc) = custom_for(cue) {
        let p = arc.as_ptr();
        let active = ACTIVE_BUF.get_or_init(|| Mutex::new(None));
        if let Ok(mut g) = active.lock() {
            *g = Some(arc);
        }
        let played = unsafe {
            PlaySoundW(
                PCWSTR(p as *const u16),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
            .as_bool()
        };
        ("custom", played)
    } else {
        let media = match cue {
            SoundCue::Switch | SoundCue::Action => "Windows Navigation Start.wav",
            SoundCue::Undo => "Windows Menu Command.wav",
        };
        if play_win_media(media) {
            ("win_media", true)
        } else {
            let bytes = cue_wav(cue);
            let played = unsafe {
                PlaySoundW(
                    PCWSTR(bytes.as_ptr() as *const u16),
                    None,
                    SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                )
                .as_bool()
            };
            ("builtin", played)
        }
    };
    log_line(&format!("sound::play({cue:?}, src={src}): ok={ok}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_wav(name: &str, bytes: &[u8]) {
        assert!(bytes.len() > 44, "{name} too small");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
    }

    #[test]
    fn embedded_wavs_valid() {
        assert_valid_wav("switch", SWITCH_WAV);
        assert_valid_wav("tick", TICK_WAV);
    }

    #[test]
    fn custom_wav_loader_validates_headers() {
        assert!(load_valid_wav_bytes("").is_none());
        let bad = std::env::temp_dir().join("takt_bad_sound_test.wav");
        let _ = fs::write(&bad, b"not a wav file at all 123456789012345678901234567890");
        assert!(load_valid_wav_bytes(&bad.to_string_lossy()).is_none());
        let _ = fs::remove_file(&bad);
    }
}

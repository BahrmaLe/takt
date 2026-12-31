use chrono::Local;
use std::fs::{create_dir_all, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use takt_core::takt_data_dir;

fn log_path() -> PathBuf {
    takt_data_dir().join("takt.log")
}

pub fn init_log() {
    let p = log_path();
    if let Some(parent) = p.parent() {
        let _ = create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).write(true).truncate(true).open(&p) {
        let _ = writeln!(
            f,
            "[{}] takt {} started (pid={})",
            Local::now().format("%Y-%m-%d %H:%M:%S"),
            env!("CARGO_PKG_VERSION"),
            std::process::id()
        );
    }
}

pub fn log_line(msg: &str) {
    let p = log_path();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{}] {msg}", Local::now().format("%H:%M:%S"));
    }
}

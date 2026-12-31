#![windows_subsystem = "windows"]

mod focus_dimmer;
mod hooks;
mod log;
mod lookup_card;
mod sound;
mod strip_hud;
mod swipe_stage;
mod toast;
mod tote;
mod tray;
mod tray_menu;
mod wallpaper;

use std::io::Write;
use takt_core::TaktConfig;
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetMessageW, PostMessageW, TranslateMessage, MSG,
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CliAction {
    RunTray,
    Version,
    ToggleAuto,
    Reload,
    Quit,
}

fn parse_cli() -> CliAction {
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--version" | "-V" => return CliAction::Version,
            "--toggle-auto" => return CliAction::ToggleAuto,
            "--reload" => return CliAction::Reload,
            "--quit" => return CliAction::Quit,
            _ => {}
        }
    }
    CliAction::RunTray
}

fn cli_to_msg(action: CliAction) -> Option<u32> {
    match action {
        CliAction::ToggleAuto => Some(tray::WM_TAKT_TOGGLE_AUTO),
        CliAction::Reload => Some(tray::WM_TAKT_RELOAD),
        CliAction::Quit => Some(tray::WM_TAKT_QUIT),
        CliAction::RunTray | CliAction::Version => None,
    }
}

fn print_version_and_exit() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let _ = writeln!(std::io::stdout(), "takt {APP_VERSION}");
}

fn forward_to_existing(msg: u32) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(tray::HOST_CLASS, None) {
            if !hwnd.0.is_null() {
                let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn main() {
    let action = parse_cli();
    if action == CliAction::Version {
        print_version_and_exit();
        return;
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
        let mutex = CreateMutexW(None, false, w!("Local\\Takt_SingleInstance"));
        let already_running = GetLastError() == ERROR_ALREADY_EXISTS;

        if already_running {
            if let Some(msg) = cli_to_msg(action) {
                forward_to_existing(msg);
            }
            drop(mutex);
            OleUninitialize();
            return;
        }

        if action == CliAction::Quit {
            drop(mutex);
            OleUninitialize();
            return;
        }

        log::init_log();
        let cfg = TaktConfig::load_or_create_default();
        sound::set_enabled(cfg.layout.sound_enabled);
        sound::configure_custom_paths(
            &cfg.layout.sound_switch_path,
            &cfg.layout.sound_action_path,
        );
        match tray::create_host_and_start(cfg) {
            Ok(hwnd) => {
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                tray::cleanup(hwnd);
            }
            Err(e) => log::log_line(&format!("startup FAILED: {e}")),
        }

        drop(mutex);
        OleUninitialize();
    }
}

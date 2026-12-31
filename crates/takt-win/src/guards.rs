use crate::layout::foreground_context;
use std::path::Path;
use std::time::{Duration, Instant};
use takt_core::expand_env_vars;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenEventW, OpenProcess, QueryFullProcessImageNameW, SetEvent,
    TerminateProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowThreadProcessId, PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
};

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process_handle: *mut core::ffi::c_void,
        process_information_class: u32,
        process_information: *mut core::ffi::c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn should_block_myasus_cmdline(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    low.contains("asus-support") || low.contains("f12myasuskey")
}

fn query_process_cmdline(pid: u32) -> Option<String> {
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut needed: u32 = 0;
        let _ = NtQueryInformationProcess(
            hp.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed < std::mem::size_of::<UnicodeString>() as u32 || needed > 65_536 {
            let _ = CloseHandle(hp);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let status = NtQueryInformationProcess(
            hp.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut _,
            needed,
            &mut needed,
        );
        let _ = CloseHandle(hp);
        if status < 0 {
            return None;
        }
        let us = &*(buf.as_ptr() as *const UnicodeString);
        if us.buffer.is_null() || us.length == 0 {
            return Some(String::new());
        }
        let chars = (us.length as usize) / 2;
        let slice = std::slice::from_raw_parts(us.buffer, chars);
        Some(String::from_utf16_lossy(slice))
    }
}

fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(hp);
        if ok.is_err() || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }
}

fn terminate_myasus_pid_if_f12(pid: u32) -> bool {
    let Some(cmd) = query_process_cmdline(pid) else {
        return false;
    };
    if !should_block_myasus_cmdline(&cmd) {
        return false;
    }
    unsafe {
        if let Ok(hp) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(hp, 0);
            let _ = CloseHandle(hp);
            return true;
        }
    }
    false
}

/// Blocks F12-launched MyASUS popup on `HSHELL_WINDOWCREATED` without touching manual launches,
/// `AsusOLEDShifter.exe`, or `AsusOSD.exe`. Works even when Fn-lock is OFF.
pub fn handle_shell_window_created(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut pid: u32 = 0;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    let Some(exe) = process_exe_name(pid) else {
        return false;
    };
    if exe.eq_ignore_ascii_case("AsusMyASUS.exe") {
        if terminate_myasus_pid_if_f12(pid) {
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return true;
        }
        return false;
    }
    if exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        let killed = kill_myasus_if_f12_triggered();
        if killed {
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return true;
        }
    }
    false
}

/// Closes rogue vendor support popup triggered by F12 key without touching normal/manual processes.
pub fn kill_myasus_if_f12_triggered() -> bool {
    let mut killed = false;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let end = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
                if name.eq_ignore_ascii_case("AsusMyASUS.exe")
                    && terminate_myasus_pid_if_f12(pe.th32ProcessID)
                {
                    killed = true;
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    killed
}

pub fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

pub fn signal_quicknote(event_name: &str, raw_exe: &str, fallback_arg: &str) {
    let we = wide_null(event_name);
    unsafe {
        if let Ok(h) = OpenEventW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0002), false, PCWSTR(we.as_ptr())) {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
            return;
        }
    }
    let exe = expand_env_vars(raw_exe);
    if Path::new(&exe).exists() {
        let wp = wide_null(&exe);
        let wa = wide_null(fallback_arg);
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wp.as_ptr()),
                PCWSTR(wa.as_ptr()),
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_block_myasus_cmdline_matches_f12_triggers_only() {
        assert!(should_block_myasus_cmdline(
            r#""C:\Program Files\WindowsApps\B9ECED6F.ASUSPCAssistant\MyASUS\AsusMyASUS.exe" asus-support://launch"#
        ));
        assert!(should_block_myasus_cmdline(
            r#""AsusMyASUS.exe" --F12MyASUSKey"#
        ));
        assert!(should_block_myasus_cmdline("f12myasuskey"));
        assert!(!should_block_myasus_cmdline(
            r#""C:\Program Files\WindowsApps\B9ECED6F.ASUSPCAssistant\MyASUS\AsusMyASUS.exe""#
        ));
        assert!(!should_block_myasus_cmdline(""));
        assert!(!should_block_myasus_cmdline("AsusOLEDShifter.exe"));
    }
}

pub struct HotCornerState {
    armed: bool,
    entered_at: Option<Instant>,
}

impl Default for HotCornerState {
    fn default() -> Self {
        Self {
            armed: true,
            entered_at: None,
        }
    }
}

impl HotCornerState {
    pub fn poll(&mut self, dwell_ms: u64) -> bool {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return false;
            }
            let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return false;
            }
            let r = mi.rcMonitor.right;
            let b = mi.rcMonitor.bottom;

            if !self.armed {
                if pt.x < r - 60 || pt.y < b - 60 {
                    self.armed = true;
                }
                self.entered_at = None;
                return false;
            }

            if pt.x < r - 24 || pt.y < b - 24 {
                self.entered_at = None;
                return false;
            }

            let lbtn = (GetAsyncKeyState(VK_LBUTTON.0 as i32) & -32768) != 0;
            let rbtn = (GetAsyncKeyState(VK_RBUTTON.0 as i32) & -32768) != 0;
            if lbtn || rbtn || foreground_context().is_fullscreen {
                self.entered_at = None;
                return false;
            }

            let now = Instant::now();
            match self.entered_at {
                None => {
                    self.entered_at = Some(now);
                    false
                }
                Some(t) if now.duration_since(t) >= Duration::from_millis(dwell_ms) => {
                    self.armed = false;
                    self.entered_at = None;
                    true
                }
                Some(_) => false,
            }
        }
    }
}

pub struct TopRightHotCornerState {
    armed: bool,
    entered_at: Option<Instant>,
}

impl Default for TopRightHotCornerState {
    fn default() -> Self {
        Self {
            armed: true,
            entered_at: None,
        }
    }
}

impl TopRightHotCornerState {
    pub fn poll(&mut self, dwell_ms: u64) -> bool {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return false;
            }
            let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return false;
            }
            let r = mi.rcMonitor.right;
            let t = mi.rcMonitor.top;

            if !self.armed {
                if pt.x < r - 60 || pt.y > t + 60 {
                    self.armed = true;
                }
                self.entered_at = None;
                return false;
            }

            if pt.x < r - 24 || pt.y > t + 24 {
                self.entered_at = None;
                return false;
            }

            let lbtn = (GetAsyncKeyState(VK_LBUTTON.0 as i32) & -32768) != 0;
            let rbtn = (GetAsyncKeyState(VK_RBUTTON.0 as i32) & -32768) != 0;
            if lbtn || rbtn || foreground_context().is_fullscreen {
                self.entered_at = None;
                return false;
            }

            let now = Instant::now();
            match self.entered_at {
                None => {
                    self.entered_at = Some(now);
                    false
                }
                Some(tm) if now.duration_since(tm) >= Duration::from_millis(dwell_ms) => {
                    self.armed = false;
                    self.entered_at = None;
                    true
                }
                Some(_) => false,
            }
        }
    }
}

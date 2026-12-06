//! Lightweight "is QQ running?" probe.
//!
//! Only process *names* are enumerated. This module never opens a process
//! handle, never reads memory and never writes to QQ. It is deliberately
//! separate from `keyfind`, which does a one-off credential scan.

/// True when at least one `QQ.exe` process exists.
#[cfg(windows)]
pub fn qq_running() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    struct Guard(HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn exe_name(entry: &PROCESSENTRY32W) -> String {
        let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        String::from_utf16_lossy(&entry.szExeFile[..end])
    }

    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let _guard = Guard(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_err() {
            return false;
        }
        loop {
            if exe_name(&entry).eq_ignore_ascii_case("QQ.exe") {
                return true;
            }
            if Process32NextW(snapshot, &mut entry).is_err() {
                return false;
            }
        }
    }
}

#[cfg(not(windows))]
pub fn qq_running() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_never_panics() {
        let _ = qq_running();
    }
}

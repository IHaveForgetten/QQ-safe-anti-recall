//! One-shot, read-only discovery of the SQLCipher credentials QQ keeps in
//! memory while it is running.
//!
//! QQ opens its databases with a raw key plus salt and, after login, the
//! literal `x'<64 hex key><32 hex salt>'` string can be found in the main
//! process's heap. Rather than guessing which one is right, every candidate is
//! cross-checked against the salt stored in plain text at byte 1024 of the
//! target database file, so no key derivation is needed to confirm a match.
//!
//! Hard rules for this module:
//! - the process is opened with [`SCAN_ACCESS`] only (query + read);
//! - memory is read with `ReadProcessMemory`; nothing is ever written;
//! - no debugging, thread creation, injection or module loading APIs are used.
//!
//! All of that only happens when the user explicitly asks for a scan.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{CoreError, CoreResult};

/// Size of the non-standard header NTQQ prepends to its SQLCipher files.
pub const NT_HEADER_SIZE: u64 = 1024;

/// One matched credential.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Credential {
    pub key_hex: String,
    pub salt_hex: String,
}

/// A database to look for, keyed by the salt read from its file header.
#[derive(Debug, Clone)]
pub struct ScanTarget {
    pub label: String,
    pub salt_hex: String,
    /// Whether the account is logged in right now. An account that is not
    /// keeps no credential in memory, so it must not keep the search going.
    pub active: bool,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct ScanProgress {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub process_index: usize,
    pub process_count: usize,
}

#[derive(Debug, Default)]
pub struct ScanOutcome {
    /// label -> credential, for every target whose salt was matched.
    pub found: HashMap<String, Credential>,
    /// Unverified key-only strings (`x'<64 hex>'`), for the cipher prober to try.
    pub key_only: Vec<String>,
    pub processes_scanned: u32,
    pub bytes_scanned: u64,
    pub elapsed_ms: u64,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

impl ScanOutcome {
    pub fn missing(&self, targets: &[ScanTarget]) -> Vec<String> {
        targets
            .iter()
            .filter(|t| !self.found.contains_key(&t.label))
            .map(|t| t.label.clone())
            .collect()
    }
}

/// Salt of an NTQQ database: bytes `1024..1020+16` of the file.
pub fn read_db_salt(db_path: &Path) -> CoreResult<[u8; 16]> {
    let mut f = std::fs::File::open(db_path)
        .map_err(|e| CoreError::DbNotFound(format!("{} ({e})", db_path.display())))?;
    f.seek(SeekFrom::Start(NT_HEADER_SIZE)).map_err(CoreError::Io)?;
    let mut salt = [0u8; 16];
    f.read_exact(&mut salt).map_err(|e| {
        CoreError::DbNotFound(format!("文件过短或不可读：{} ({e})", db_path.display()))
    })?;
    Ok(salt)
}

pub fn target_for(label: impl Into<String>, db_path: &Path) -> CoreResult<ScanTarget> {
    Ok(ScanTarget {
        label: label.into(),
        salt_hex: hex(&read_db_salt(db_path)?),
        active: true,
    })
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 0xf) as usize] as char);
    }
    s
}

/// A credential string found in memory; `salt_hex` is `None` for the key-only form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hit {
    pub key_hex: String,
    pub salt_hex: Option<String>,
}

fn hex_run(buf: &[u8], start: usize, max: usize) -> usize {
    let mut n = 0;
    while n < max && buf.get(start + n).is_some_and(u8::is_ascii_hexdigit) {
        n += 1;
    }
    n
}

fn lower_ascii(src: &[u8]) -> String {
    src.iter().map(|b| b.to_ascii_lowercase() as char).collect()
}

/// Pure matcher for `x'<hex>'` credential strings inside a byte buffer.
///
/// A match cut off by the end of the buffer is simply not reported; callers
/// keep an overlap between chunks so such matches are seen whole next time.
pub(crate) fn find_credentials(buf: &[u8]) -> Vec<Hit> {
    const FULL: usize = 64 + 32;
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(off) = buf[i..].iter().position(|&b| b == b'x') {
        let at = i + off;
        if buf.get(at + 1) == Some(&b'\'') {
            let digits = at + 2;
            let n = hex_run(buf, digits, FULL);
            let terminated = !buf.get(digits + n).is_some_and(u8::is_ascii_hexdigit);
            let (salt, end) = if n == FULL {
                (Some(lower_ascii(&buf[digits + 64..digits + FULL])), digits + FULL)
            } else if n == 64 {
                (None, digits + 64)
            } else {
                (None, 0)
            };
            if end != 0 && terminated {
                out.push(Hit {
                    key_hex: lower_ascii(&buf[digits..digits + 64]),
                    salt_hex: salt,
                });
                i = end;
                continue;
            }
        }
        i = at + 1;
    }
    out
}

#[cfg(windows)]
pub use win::scan;

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
        Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Memory::{
        MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
        PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS,
        PAGE_READONLY, PAGE_READWRITE, VirtualQueryEx,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    /// The only rights this module ever requests on the QQ process.
    pub const SCAN_ACCESS: PROCESS_ACCESS_RIGHTS =
        PROCESS_ACCESS_RIGHTS(PROCESS_QUERY_INFORMATION.0 | PROCESS_VM_READ.0);

    const CHUNK: usize = 16 << 20;
    /// Longest credential string (2 + 96 + 1 bytes) plus slack, re-scanned across chunk seams.
    const OVERLAP: usize = 128;
    const MAX_KEY_ONLY: usize = 64;

    struct ProcInfo {
        pid: u32,
        is_main: bool,
    }

    fn wide(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn list_qq_processes() -> CoreResult<Vec<ProcInfo>> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
                .map_err(|e| CoreError::Win(format!("无法枚举进程：{}", e.message())))?;
            struct Guard(HANDLE);
            impl Drop for Guard {
                fn drop(&mut self) {
                    unsafe {
                        let _ = CloseHandle(self.0);
                    }
                }
            }
            let _guard = Guard(snap);

            let mut pe = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut pids: Vec<u32> = Vec::new();
            if Process32FirstW(snap, &mut pe).is_ok() {
                loop {
                    if wide(&pe.szExeFile).eq_ignore_ascii_case("QQ.exe") {
                        pids.push(pe.th32ProcessID);
                    }
                    if Process32NextW(snap, &mut pe).is_err() {
                        break;
                    }
                }
            }
            if pids.is_empty() {
                return Err(CoreError::QqNotRunning("没有找到正在运行的 QQ.exe".into()));
            }
            let mut procs: Vec<ProcInfo> = pids
                .into_iter()
                .map(|pid| ProcInfo {
                    pid,
                    is_main: has_wrapper_module(pid),
                })
                .collect();
            // The process hosting wrapper.node holds the database handles; try it first.
            procs.sort_by_key(|p| !p.is_main);
            Ok(procs)
        }
    }

    /// `true` when the process has `wrapper.node` (NTQQ's native kernel) loaded.
    pub fn has_wrapper_module(pid: u32) -> bool {
        const ERROR_BAD_LENGTH: i32 = 24;
        unsafe {
            // The module list can change while it is snapshotted; retry on ERROR_BAD_LENGTH.
            let mut snap = None;
            for _ in 0..5 {
                match CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) {
                    Ok(h) => {
                        snap = Some(h);
                        break;
                    }
                    Err(e) if e.code().0 & 0xffff == ERROR_BAD_LENGTH => continue,
                    Err(_) => break,
                }
            }
            let Some(snap) = snap else { return false };
            let mut me = MODULEENTRY32W {
                dwSize: size_of::<MODULEENTRY32W>() as u32,
                ..Default::default()
            };
            let mut found = false;
            if Module32FirstW(snap, &mut me).is_ok() {
                loop {
                    if wide(&me.szModule).eq_ignore_ascii_case("wrapper.node") {
                        found = true;
                        break;
                    }
                    if Module32NextW(snap, &mut me).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
            found
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Pass {
        Private,
        Shared,
    }

    fn region_usable(mbi: &MEMORY_BASIC_INFORMATION, pass: Pass) -> bool {
        if mbi.State != MEM_COMMIT {
            return false;
        }
        if mbi.Protect.0 & PAGE_GUARD.0 != 0 || mbi.Protect.0 & 0xff == PAGE_NOACCESS.0 {
            return false;
        }
        match pass {
            Pass::Private => mbi.Type == MEM_PRIVATE,
            Pass::Shared => mbi.Type == MEM_IMAGE || mbi.Type == MEM_MAPPED,
        }
    }

    /// Readable means the base protection allows reads; modifier bits such as
    /// `PAGE_NOCACHE` live above the low byte and are ignored here.
    fn readable(protect: PAGE_PROTECTION_FLAGS) -> bool {
        let base = PAGE_PROTECTION_FLAGS(protect.0 & 0xff);
        [
            PAGE_READONLY,
            PAGE_READWRITE,
            PAGE_EXECUTE_READ,
            PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY,
        ]
        .contains(&base)
    }

    fn for_each_region(handle: HANDLE, pass: Pass, mut f: impl FnMut(usize, usize)) {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let mut addr = 0usize;
        unsafe {
            loop {
                let n = VirtualQueryEx(
                    handle,
                    Some(addr as *const _),
                    &mut mbi,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                );
                if n == 0 {
                    break;
                }
                let base = mbi.BaseAddress as usize;
                let Some(next) = base.checked_add(mbi.RegionSize) else { break };
                if mbi.RegionSize == 0 || next <= addr {
                    break;
                }
                if region_usable(&mbi, pass) && readable(mbi.Protect) {
                    f(base, mbi.RegionSize);
                }
                addr = next;
            }
        }
    }

    struct OpenedProcess(HANDLE);

    impl Drop for OpenedProcess {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Scan every `QQ.exe` for credentials matching any of `targets`.
    pub fn scan(
        targets: &[ScanTarget],
        cancel: &AtomicBool,
        mut progress: impl FnMut(ScanProgress),
    ) -> CoreResult<ScanOutcome> {
        let started = Instant::now();
        let procs = list_qq_processes()?;
        let mut outcome = ScanOutcome::default();

        let wanted: HashMap<String, &ScanTarget> = targets
            .iter()
            .map(|t| (t.salt_hex.to_ascii_lowercase(), t))
            .collect();
        let mut opened: Vec<OpenedProcess> = Vec::new();
        for p in &procs {
            match unsafe { OpenProcess(SCAN_ACCESS, false, p.pid) } {
                Ok(h) => opened.push(OpenedProcess(h)),
                Err(e) => outcome
                    .errors
                    .push(format!("进程 {} 无法打开（代码 {}）", p.pid, e.code().0 & 0xffff)),
            }
        }
        if opened.is_empty() {
            return Err(CoreError::ProcessAccess(
                "没有可读取的 QQ 进程，可能需要以管理员身份运行".into(),
            ));
        }

        let mut touched = vec![false; opened.len()];
        // The search is over once every logged-in account is accounted for.
        // Accounts that are not logged in are still picked up if met by chance.
        let sought: Vec<&str> = targets.iter().filter(|t| t.active).map(|t| t.label.as_str()).collect();
        let all_found = |outcome: &ScanOutcome| {
            if sought.is_empty() {
                outcome.found.len() >= targets.len()
            } else {
                sought.iter().all(|label| outcome.found.contains_key(*label))
            }
        };

        // Heap (private) memory is where the credential lives; only fall back to
        // image/mapped regions when the first pass came up short.
        for pass in [Pass::Private, Pass::Shared] {
            if all_found(&outcome) {
                break;
            }
            if cancel.load(Ordering::Relaxed) {
                outcome.cancelled = true;
                break;
            }
            // (size, process index, base)
            let mut regions: Vec<(usize, usize, usize)> = Vec::new();
            for (pi, h) in opened.iter().enumerate() {
                for_each_region(h.0, pass, |base, size| regions.push((size, pi, base)));
            }
            let total: u64 = regions.iter().map(|r| r.0 as u64).sum();
            let mut done: u64 = 0;
            for (size, pi, base) in regions {
                if cancel.load(Ordering::Relaxed) {
                    outcome.cancelled = true;
                    break;
                }
                touched[pi] = true;
                let handle = opened[pi].0;
                let outcome = &mut outcome;
                let wanted = &wanted;
                scan_region(handle, base, size, CHUNK, |hit| absorb(hit, wanted, outcome));
                outcome.bytes_scanned += size as u64;
                done += size as u64;
                progress(ScanProgress {
                    bytes_done: done,
                    bytes_total: total,
                    process_index: pi,
                    process_count: opened.len(),
                });
                if all_found(outcome) {
                    break;
                }
            }
        }
        outcome.processes_scanned = touched.iter().filter(|t| **t).count() as u32;
        outcome.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(outcome)
    }

    /// Record a hit if it is new and either matches a wanted salt or is a usable key-only form.
    fn absorb(hit: Hit, wanted: &HashMap<String, &ScanTarget>, outcome: &mut ScanOutcome) {
        match hit.salt_hex {
            Some(salt) => {
                if let Some(t) = wanted.get(&salt) {
                    outcome.found.entry(t.label.clone()).or_insert(Credential {
                        key_hex: hit.key_hex,
                        salt_hex: salt,
                    });
                }
            }
            None => {
                if outcome.key_only.len() < MAX_KEY_ONLY && !outcome.key_only.contains(&hit.key_hex) {
                    outcome.key_only.push(hit.key_hex);
                }
            }
        }
    }

    /// Read one region in `chunk`-sized pieces and feed every credential hit to `sink`.
    fn scan_region(handle: HANDLE, base: usize, size: usize, chunk: usize, mut sink: impl FnMut(Hit)) {
        debug_assert!(chunk >= OVERLAP);
        let mut buf = vec![0u8; chunk + OVERLAP];
        let mut off = 0usize;
        let mut carried = 0usize; // overlap bytes kept at the front of `buf`
        while off < size {
            let want = (size - off).min(chunk);
            let ok = unsafe {
                let mut got = 0usize;
                ReadProcessMemory(
                    handle,
                    (base + off) as *const _,
                    buf[carried..].as_mut_ptr().cast(),
                    want,
                    Some(&mut got),
                )
                .is_ok()
                    .then_some(got)
            };
            let Some(got) = ok.filter(|g| *g > 0) else {
                // The region may have been released meanwhile; skip this piece.
                carried = 0;
                off += want;
                continue;
            };
            let view_len = carried + got;
            for hit in find_credentials(&buf[..view_len]) {
                sink(hit);
            }
            let full = got == want && off + want < size;
            let overlap_start = view_len.saturating_sub(OVERLAP);
            carried = if full { view_len - overlap_start } else { 0 };
            if carried > 0 {
                buf.copy_within(overlap_start..view_len, 0);
            }
            off += want;
        }
    }

    #[cfg(test)]
    pub(super) mod tests {
        use super::*;

        #[test]
        fn access_mask_is_query_and_read_only() {
            use windows::Win32::System::Threading::{
                PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
            };
            let mask = SCAN_ACCESS.0;
            assert_eq!(mask, 0x0400 | 0x0010);
            // Writing, remote threads, handle duplication and memory management
            // must all be absent from the mask.
            for forbidden in [PROCESS_VM_WRITE, PROCESS_VM_OPERATION, PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE] {
                assert_eq!(mask & forbidden.0, 0);
            }
        }

        #[test]
        fn region_reader_finds_credentials_across_chunk_seams() {
            use windows::Win32::System::Threading::GetCurrentProcess;
            let key = "0123456789abcdef".repeat(4);
            let salt = "ab".repeat(16);
            let credential = format!("x'{key}{salt}'");
            let mut data = vec![b'.'; 4096];
            // one straddling the 256-byte seam, one at the very end, one cut off on purpose
            data[250..250 + credential.len()].copy_from_slice(credential.as_bytes());
            let last = 4096 - credential.len();
            data[last..].copy_from_slice(credential.as_bytes());
            data[600..600 + 40].copy_from_slice(&credential.as_bytes()[..40]);

            let mut found = 0;
            scan_region(unsafe { GetCurrentProcess() }, data.as_ptr() as usize, data.len(), 256, |_hit| {
                found += 1
            });
            assert_eq!(found, 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_full_and_key_only_forms() {
        let key = "0123456789abcdef".repeat(4);
        let salt = "ab".repeat(16);
        let mut buf = Vec::new();
        buf.extend_from_slice(b"junk");
        buf.extend_from_slice(format!("x'{key}{salt}'").as_bytes());
        buf.extend_from_slice(b",");
        buf.extend_from_slice(format!("x'{}'", "AB".repeat(32)).as_bytes());
        let hits = find_credentials(&buf);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].key_hex, key);
        assert_eq!(hits[0].salt_hex.as_deref(), Some(salt.as_str()));
        assert_eq!(hits[1].key_hex, "ab".repeat(32));
        assert!(hits[1].salt_hex.is_none());
    }

    #[test]
    fn rejects_malformed_and_truncated() {
        // 95 hex digits, then the quote: not a valid credential
        assert!(find_credentials(format!("x'{}'", "a".repeat(95)).as_bytes()).is_empty());
        // cut off at the end of the buffer; the caller's overlap handles it
        assert!(find_credentials(format!("x'{}", "a".repeat(97)).as_bytes()).is_empty());
        // bare hex without the x' prefix is ignored
        assert!(find_credentials("a".repeat(96).as_bytes()).is_empty());
        // 97 hex digits is not a credential either
        assert!(find_credentials(format!("x'{}'", "a".repeat(97)).as_bytes()).is_empty());
    }

    #[test]
    fn unterminated_full_form_is_still_accepted() {
        let key = "11".repeat(32);
        let salt = "22".repeat(16);
        let hits = find_credentials(format!("x'{key}{salt}").as_bytes());
        assert_eq!(hits[0].salt_hex.as_deref(), Some(salt.as_str()));
    }

    #[test]
    fn hex_encoding_is_lowercase() {
        assert_eq!(hex(&[0x00, 0xff, 0x10]), "00ff10");
    }

    #[test]
    fn salt_is_read_after_the_custom_header() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("fake.db");
        let mut data = vec![0u8; 1024 + 64];
        data[1024..1040].copy_from_slice(&[7u8; 16]);
        std::fs::write(&p, &data).unwrap();
        assert_eq!(read_db_salt(&p).unwrap(), [7u8; 16]);
        assert_eq!(target_for("acc", &p).unwrap().salt_hex, "07".repeat(16));
    }
}

//! Byte-level, read-only copies of QQ's message database.
//!
//! NTQQ files are laid out as `[1024-byte custom header][SQLCipher pages]`,
//! with recent changes sitting in the `-wal` file until QQ checkpoints them.
//! SQLite cannot open the original directly, and it must not: this module is
//! the only code allowed near QQ's data, and it only ever *reads* source
//! files and writes into its own snapshot directory.
//!
//! Consistency model: a snapshot is always "the main file as of some WAL
//! restart, plus a prefix of the current WAL generation". A WAL generation is
//! identified by the salt in its header; whenever that salt differs from the
//! one the snapshot was built on, the main file is copied again first. During
//! each copy the source's size and modification time are compared before and
//! after, and the attempt is retried if they moved.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::error::{CoreError, CoreResult};
use crate::keyfind::NT_HEADER_SIZE;

const COPY_BUF: usize = 8 << 20;
const MAX_ATTEMPTS: u32 = 3;
/// SQLCipher page size NTQQ uses. The main file after its custom header is an
/// integer number of these pages.
const PAGE_SIZE: usize = 4096;
/// A WAL file shorter than this has no header, i.e. no generation at all.
const WAL_HEADER: usize = 32;

#[derive(Debug, Clone)]
pub struct NtDbPaths {
    pub db: PathBuf,
}

#[derive(Debug, Clone)]
pub struct SnapshotPaths {
    /// Where the header-stripped copy lives; its `-wal` / `-shm` sit next to it.
    pub db: PathBuf,
}

impl SnapshotPaths {
    pub fn wal(&self) -> PathBuf {
        wal_path(&self.db)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    mtime_ns: u128,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SnapshotState {
    wal_salt: Option<[u8; 8]>,
    db_stamp: Option<Stamp>,
    /// Fingerprint of every page in our copy. QQ checkpoints on almost every
    /// write, so a wholesale copy each poll would mean hundreds of MB of disk
    /// writes; comparing these lets us patch only the pages that really moved.
    page_hashes: Vec<u64>,
    /// False until the snapshot is known to consist of whole SQLCipher pages.
    incremental: bool,
    /// Bytes of the current WAL generation already mirrored in our copy.
    wal_len: u64,
}

impl SnapshotState {
    pub fn has_snapshot(&self) -> bool {
        self.db_stamp.is_some()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RefreshReport {
    /// The main file was copied in full in this refresh.
    pub full_copy: bool,
    /// Pages patched in place instead of a full copy.
    pub partial_pages: u32,
    pub retries: u32,
    pub wal_bytes: u64,
}

pub fn wal_path(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", db.display()))
}

pub fn shm_path(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}-shm", db.display()))
}

/// Forget our copy and everything we knew about it, so the next refresh takes a
/// clean full copy. Used when the snapshot turns out to be unreadable.
pub fn invalidate(paths: &SnapshotPaths, state: &mut SnapshotState) {
    *state = SnapshotState::default();
    let _ = fs::remove_file(&paths.db);
    let _ = fs::remove_file(wal_path(&paths.db));
    let _ = fs::remove_file(shm_path(&paths.db));
}

/// Open a QQ-owned file strictly for reading.
///
/// On Windows the access mode is pinned to `GENERIC_READ`, so even a bug
/// elsewhere cannot turn this handle into a write, lock or truncate.
fn open_source_readonly(path: &Path) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const GENERIC_READ: u32 = 0x8000_0000;
        OpenOptions::new().read(true).access_mode(GENERIC_READ).open(path)
    }
    #[cfg(not(windows))]
    {
        OpenOptions::new().read(true).open(path)
    }
}

fn stamp(file: &File) -> std::io::Result<Stamp> {
    let meta = file.metadata()?;
    let mtime_ns = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    Ok(Stamp { len: meta.len(), mtime_ns })
}

fn path_stamp(path: &Path) -> std::io::Result<Stamp> {
    stamp(&open_source_readonly(path)?)
}

/// Generation salt of the WAL opened as `file`, positioned anywhere.
fn wal_salt(file: &mut File) -> std::io::Result<Option<[u8; 8]>> {
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; WAL_HEADER];
    let n = read_up_to(file, &mut header)?;
    if n < WAL_HEADER {
        return Ok(None);
    }
    let mut salt = [0u8; 8];
    salt.copy_from_slice(&header[16..24]);
    Ok(Some(salt))
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn copy_exactly(src: &mut File, dst: &mut File, mut remaining: u64) -> std::io::Result<()> {
    let mut buf = vec![0u8; COPY_BUF];
    while remaining > 0 {
        let want = remaining.min(COPY_BUF as u64) as usize;
        let n = read_up_to(src, &mut buf[..want])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "源文件在复制过程中变短",
            ));
        }
        dst.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    dst.flush()
}

enum Retry {
    Unstable,
    Fatal(CoreError),
}

type StepResult = Result<(), Retry>;

impl From<std::io::Error> for Retry {
    fn from(e: std::io::Error) -> Self {
        Retry::Fatal(CoreError::Snapshot(e.to_string()))
    }
}

fn copy_main_file(src: &Path, dst: &Path) -> StepResult {
    let mut source = open_source_readonly(src).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Retry::Fatal(CoreError::DbNotFound(src.display().to_string()))
        } else {
            Retry::Fatal(CoreError::Snapshot(format!("无法读取 {}：{e}", src.display())))
        }
    })?;
    let before = stamp(&source)?;
    if before.len <= NT_HEADER_SIZE {
        return Err(Retry::Fatal(CoreError::Snapshot(format!(
            "{} 不是有效的 NTQQ 数据库（过小）",
            src.display()
        ))));
    }
    let tmp = PathBuf::from(format!("{}.tmp", dst.display()));
    {
        let mut out = File::create(&tmp)?;
        source.seek(SeekFrom::Start(NT_HEADER_SIZE))?;
        copy_exactly(&mut source, &mut out, before.len - NT_HEADER_SIZE)?;
        out.sync_all()?;
    }
    if stamp(&source)? != before {
        let _ = fs::remove_file(&tmp);
        return Err(Retry::Unstable);
    }
    fs::rename(&tmp, dst)?;
    Ok(())
}

/// Cheap page fingerprint. SQLCipher stores a page HMAC in the trailing bytes,
/// so any change to the encrypted page shows up there; the leading bytes cover
/// free or zero-filled pages. Hashing 96 bytes instead of 4096 keeps a poll
/// cheap even for a 160 MB database.
fn hash_page(page: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in page[..32].iter().chain(page[page.len() - 64..].iter()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Fingerprints of all whole pages in `file`, starting at `offset`.
fn hash_pages_of(path: &Path, offset: u64, len: u64) -> std::io::Result<Vec<u64>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; COPY_BUF];
    let mut remaining = len;
    let mut hashes = Vec::with_capacity((len / PAGE_SIZE as u64) as usize);
    while remaining >= PAGE_SIZE as u64 {
        let whole = ((remaining.min(COPY_BUF as u64) as usize) / PAGE_SIZE) * PAGE_SIZE;
        let n = read_up_to(&mut file, &mut buf[..whole])?;
        if n < PAGE_SIZE {
            break;
        }
        for page in buf[..n].chunks_exact(PAGE_SIZE) {
            hashes.push(hash_page(page));
        }
        remaining -= n as u64;
        if n < whole {
            break;
        }
    }
    Ok(hashes)
}

/// Full copy, then remember its page fingerprints for later incremental syncs.
fn full_copy_main(src: &Path, dst: &Path, state: &mut SnapshotState) -> StepResult {
    copy_main_file(src, dst)?;
    let len = fs::metadata(dst)?.len();
    state.page_hashes = hash_pages_of(dst, 0, len)?;
    state.incremental = !state.page_hashes.is_empty();
    state.db_stamp = Some(path_stamp(src)?);
    Ok(())
}

/// Patch only the main-file pages that differ from our copy.
///
/// The source is read strictly through a read-only handle. Its size and
/// modification time are compared before and after; if QQ wrote during the
/// scan, the whole attempt is retried. A rejected attempt leaves the old
/// fingerprints in place, so the retry re-checks every page and converges.
fn sync_main_pages(
    src: &Path,
    dst: &Path,
    state: &mut SnapshotState,
    report: &mut RefreshReport,
) -> StepResult {
    let mut source = open_source_readonly(src).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Retry::Fatal(CoreError::DbNotFound(src.display().to_string()))
        } else {
            Retry::Fatal(CoreError::Snapshot(format!("无法读取 {}：{e}", src.display())))
        }
    })?;
    let before = stamp(&source)?;
    if before.len <= NT_HEADER_SIZE {
        return Err(Retry::Fatal(CoreError::Snapshot(format!(
            "{} 不是有效的 NTQQ 数据库（过小）",
            src.display()
        ))));
    }
    let payload_len = before.len - NT_HEADER_SIZE;
    if payload_len % PAGE_SIZE as u64 != 0 {
        // An unfamiliar layout: fall back to a plain full copy.
        full_copy_main(src, dst, state)?;
        report.full_copy = true;
        return Ok(());
    }

    let pages = (payload_len / PAGE_SIZE as u64) as usize;
    let mut out = OpenOptions::new().create(true).write(true).open(dst)?;
    out.set_len(payload_len)?;
    source.seek(SeekFrom::Start(NT_HEADER_SIZE))?;
    let mut buf = vec![0u8; COPY_BUF];
    let mut hashes = Vec::with_capacity(pages);
    let mut index = 0usize;
    while index < pages {
        let capacity = (COPY_BUF / PAGE_SIZE) * PAGE_SIZE;
        let want = ((pages - index) * PAGE_SIZE).min(capacity);
        let n = read_up_to(&mut source, &mut buf[..want])?;
        if n < PAGE_SIZE {
            break;
        }
        for (i, page) in buf[..n].chunks_exact(PAGE_SIZE).enumerate() {
            let hash = hash_page(page);
            hashes.push(hash);
            if state.page_hashes.get(index + i) != Some(&hash) {
                out.seek(SeekFrom::Start(((index + i) * PAGE_SIZE) as u64))?;
                out.write_all(page)?;
                report.partial_pages += 1;
            }
        }
        index += n / PAGE_SIZE;
        if n < want {
            break;
        }
    }
    out.flush()?;
    if stamp(&source)? != before {
        return Err(Retry::Unstable);
    }
    state.incremental = !hashes.is_empty();
    state.page_hashes = hashes;
    state.db_stamp = Some(before);
    Ok(())
}

fn copy_wal(src: &Path, dst: &Path) -> Result<u64, Retry> {
    let mut source = open_source_readonly(src)?;
    let before = stamp(&source)?;
    let expected_salt = wal_salt(&mut source)?;
    source.seek(SeekFrom::Start(0))?;
    let tmp = PathBuf::from(format!("{}.tmp", dst.display()));
    {
        let mut out = File::create(&tmp)?;
        copy_exactly(&mut source, &mut out, before.len)?;
        out.sync_all()?;
    }
    // QQ may checkpoint or restart its WAL while we copy. A destination made
    // from two generations has a valid old header but invalid tail frames, so
    // reject it before it can replace the last good snapshot.
    if stamp(&source)? != before || wal_salt(&mut source)? != expected_salt {
        let _ = fs::remove_file(&tmp);
        return Err(Retry::Unstable);
    }
    fs::rename(&tmp, dst)?;
    Ok(before.len)
}

/// WAL frames are append-only inside one salt generation. Copy just the tail
/// instead of rewriting the whole (often tens of MB) file on every poll.
fn append_wal(src: &Path, dst: &Path, from: u64, to: u64) -> Result<u64, Retry> {
    let mut source = open_source_readonly(src)?;
    let before = stamp(&source)?;
    if before.len != to {
        return Err(Retry::Unstable);
    }
    let expected_salt = wal_salt(&mut source)?;
    source.seek(SeekFrom::Start(from))?;
    let mut out = OpenOptions::new().append(true).open(dst)?;
    copy_exactly(&mut source, &mut out, to - from)?;
    out.sync_all()?;
    drop(out);
    if stamp(&source)? != before || wal_salt(&mut source)? != expected_salt {
        // Do not leave a mixed-generation WAL behind. The next attempt will
        // take the full-copy path because the destination no longer matches
        // `SnapshotState::wal_len`.
        let _ = OpenOptions::new().write(true).open(dst)?.set_len(from);
        return Err(Retry::Unstable);
    }
    Ok(to)
}

fn try_refresh(
    src: &NtDbPaths,
    dst: &SnapshotPaths,
    force_full: bool,
    state: &mut SnapshotState,
    report: &mut RefreshReport,
) -> StepResult {
    let src_wal = wal_path(&src.db);
    let src_salt = match open_source_readonly(&src_wal) {
        Ok(mut f) => wal_salt(&mut f)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(Retry::from(e)),
    };

    // A full copy is only needed on first use or when a fresh, independently
    // verified copy is requested (the monitor's confirmation pass). QQ
    // checkpoints on almost every write, so on normal polls we compare page
    // fingerprints and patch just the pages that moved.
    let db_stamp = path_stamp(&src.db).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Retry::Fatal(CoreError::DbNotFound(src.db.display().to_string()))
        } else {
            Retry::from(e)
        }
    })?;
    let need_full = force_full
        || !state.has_snapshot()
        || !dst.db.exists()
        || !state.incremental
        || state.page_hashes.is_empty();
    // QQ only rewrites the main file on a checkpoint. Between checkpoints the
    // stamp is unchanged, so the whole page scan (reading hundreds of MB) can
    // be skipped: only the WAL grew.
    // Our copy must still be exactly the payload we fingerprinted; a truncated
    // or replaced file means those fingerprints no longer describe it.
    let dst_intact = fs::metadata(&dst.db)
        .map(|m| m.len() == db_stamp.len.saturating_sub(NT_HEADER_SIZE))
        .unwrap_or(false);
    let main_unchanged = !need_full && dst_intact && state.db_stamp == Some(db_stamp) && state.wal_salt == src_salt;
    if need_full {
        full_copy_main(&src.db, &dst.db, state)?;
        report.full_copy = true;
    } else if !main_unchanged {
        sync_main_pages(&src.db, &dst.db, state, report)?;
    }

    let dst_wal = wal_path(&dst.db);
    match src_salt {
        Some(expected) => {
            // The generation may have restarted while the main file was being
            // copied. Never append a new generation to an old destination.
            let mut source_wal = open_source_readonly(&src_wal)?;
            if wal_salt(&mut source_wal)? != Some(expected) {
                return Err(Retry::Unstable);
            }
            drop(source_wal);
            let src_len = path_stamp(&src_wal)?.len;
            let dst_len = fs::metadata(&dst_wal).map(|m| m.len()).unwrap_or(0);
            let can_append = !force_full
                && state.wal_salt == Some(expected)
                && state.wal_len > 0
                && dst_len == state.wal_len
                && src_len >= state.wal_len;
            if can_append && src_len > state.wal_len {
                report.wal_bytes = append_wal(&src_wal, &dst_wal, state.wal_len, src_len)?;
            } else if can_append {
                report.wal_bytes = src_len;
            } else {
                let _ = fs::remove_file(&dst_wal);
                report.wal_bytes = copy_wal(&src_wal, &dst_wal)?;
            }
            let mut copied = open_source_readonly(&dst_wal)?;
            if wal_salt(&mut copied)? != Some(expected) {
                // The WAL was restarted while it was being copied.
                return Err(Retry::Unstable);
            }
            state.wal_len = report.wal_bytes;
        }
        None => {
            let _ = fs::remove_file(&dst_wal);
            report.wal_bytes = 0;
            state.wal_len = 0;
        }
    }
    // Always rebuilt from the WAL by SQLite; never trust a stale one.
    let _ = fs::remove_file(shm_path(&dst.db));

    state.wal_salt = src_salt;
    state.db_stamp = Some(db_stamp);
    Ok(())
}

/// Bring `dst` in line with `src`.
///
/// `force_full` re-copies the main file even when the WAL generation is
/// unchanged; the monitor uses it to rule out a torn snapshot before reporting
/// a message as gone.
pub fn refresh(
    src: &NtDbPaths,
    dst: &SnapshotPaths,
    force_full: bool,
    state: &mut SnapshotState,
) -> CoreResult<RefreshReport> {
    if let Some(dir) = dst.db.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| CoreError::Snapshot(format!("无法创建快照目录：{e}")))?;
    }
    let mut report = RefreshReport::default();
    for attempt in 0..MAX_ATTEMPTS {
        if attempt > 0 {
            report.retries += 1;
        }
        match try_refresh(src, dst, force_full, state, &mut report) {
            Ok(()) => return Ok(report),
            Err(Retry::Unstable) => continue,
            Err(Retry::Fatal(e)) => return Err(e),
        }
    }
    Err(CoreError::SnapshotUnstable)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        /// Keeps the temporary directory alive for as long as the fixture is used.
        _dir: tempfile::TempDir,
        src: NtDbPaths,
        dst: SnapshotPaths,
    }

    fn build(payload: &[u8], wal: Option<&[u8]>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let src_db = dir.path().join("src").join("nt_msg.db");
        let dst_db = dir.path().join("snap").join("nt_msg.db");
        fs::create_dir_all(src_db.parent().unwrap()).unwrap();
        let mut data = vec![0xABu8; NT_HEADER_SIZE as usize];
        data.extend_from_slice(payload);
        fs::write(&src_db, &data).unwrap();
        if let Some(wal) = wal {
            fs::write(wal_path(&src_db), wal).unwrap();
        }
        Fixture {
            _dir: dir,
            src: NtDbPaths { db: src_db },
            dst: SnapshotPaths { db: dst_db },
        }
    }

    fn wal_with_salt(salt: u8, frames: usize) -> Vec<u8> {
        let mut wal = vec![0u8; WAL_HEADER];
        wal[16..24].copy_from_slice(&[salt; 8]);
        wal.extend(std::iter::repeat_n(0x5A, frames));
        wal
    }

    fn digest(path: &Path) -> Vec<u8> {
        fs::read(path).unwrap()
    }

    #[test]
    fn strips_header_and_tracks_wal_generation() {
        let payload: Vec<u8> = (0..4096usize).map(|i| (i % 251) as u8).collect();
        let fx = build(&payload, Some(&wal_with_salt(1, 300)));
        let mut state = SnapshotState::default();

        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(r.full_copy);
        assert_eq!(digest(&fx.dst.db), payload);
        assert_eq!(digest(&fx.dst.wal()), wal_with_salt(1, 300));

        // same generation, only the WAL grew: no main-file copy
        let grown = wal_with_salt(1, 900);
        fs::write(wal_path(&fx.src.db), &grown).unwrap();
        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(!r.full_copy);
        assert_eq!(r.partial_pages, 0);
        assert_eq!(r.wal_bytes, grown.len() as u64);
        assert_eq!(digest(&fx.dst.wal()), grown);

        // New WAL generation and a changed main file: only the changed page is
        // patched, no wholesale copy.
        let swapped: Vec<u8> = payload.iter().map(|b| b.wrapping_add(1)).collect();
        let mut data = vec![0xABu8; NT_HEADER_SIZE as usize];
        data.extend_from_slice(&swapped);
        fs::write(&fx.src.db, &data).unwrap();
        fs::write(wal_path(&fx.src.db), wal_with_salt(2, 10)).unwrap();
        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(!r.full_copy);
        assert_eq!(r.partial_pages, 1);
        assert_eq!(digest(&fx.dst.db), swapped);
        assert_eq!(digest(&fx.dst.wal()), wal_with_salt(2, 10));
        assert!(!shm_path(&fx.dst.db).exists());
    }

    #[test]
    fn main_file_change_without_wal_is_detected() {
        // A tiny, non-page-aligned database (the fallback path) changes in
        // place; the copy must follow.
        let fx = build(&[1, 1, 1], None);
        let mut state = SnapshotState::default();
        refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert_eq!(digest(&fx.dst.db), vec![1, 1, 1]);

        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(&fx.src.db, vec![0xABu8; NT_HEADER_SIZE as usize + 4]).unwrap();
        let report = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(report.full_copy);
        assert_eq!(digest(&fx.dst.db), vec![0xABu8; 4]);
    }

    #[test]
    fn force_full_recopies_even_in_same_generation() {
        let payload = vec![7u8; PAGE_SIZE];
        let fx = build(&payload, Some(&wal_with_salt(9, 16)));
        let mut state = SnapshotState::default();
        assert!(refresh(&fx.src, &fx.dst, false, &mut state).unwrap().full_copy);
        assert!(!refresh(&fx.src, &fx.dst, false, &mut state).unwrap().full_copy);
        assert!(refresh(&fx.src, &fx.dst, true, &mut state).unwrap().full_copy);
    }

    /// A page-level sync must notice a changed page without copying the rest.
    /// Real SQLCipher pages carry their HMAC in the trailing bytes, so the
    /// modified byte here is placed there.
    #[test]
    fn only_changed_pages_are_patched() {
        let payload: Vec<u8> = (0..PAGE_SIZE * 4).map(|i| (i % 251) as u8).collect();
        let fx = build(&payload, Some(&wal_with_salt(5, 16)));
        let mut state = SnapshotState::default();
        assert!(refresh(&fx.src, &fx.dst, false, &mut state).unwrap().full_copy);
        assert_eq!(refresh(&fx.src, &fx.dst, false, &mut state).unwrap().partial_pages, 0);

        let mut changed = payload.clone();
        changed[PAGE_SIZE * 2 - 10] ^= 0xff;
        let mut data = vec![0xABu8; NT_HEADER_SIZE as usize];
        data.extend_from_slice(&changed);
        fs::write(&fx.src.db, &data).unwrap();
        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(!r.full_copy);
        assert_eq!(r.partial_pages, 1);
        assert_eq!(digest(&fx.dst.db), changed);
    }

    #[test]
    fn a_rewound_wal_falls_back_to_a_full_copy() {
        let payload = vec![7u8; PAGE_SIZE];
        let fx = build(&payload, Some(&wal_with_salt(3, 64)));
        let mut state = SnapshotState::default();
        refresh(&fx.src, &fx.dst, false, &mut state).unwrap();

        let grown = wal_with_salt(3, 200);
        fs::write(wal_path(&fx.src.db), &grown).unwrap();
        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert_eq!(r.wal_bytes, grown.len() as u64);
        assert_eq!(digest(&fx.dst.wal()), grown, "the appended tail must be exact");

        // Same salt but a shorter WAL: appending would corrupt the copy.
        let shorter = wal_with_salt(3, 20);
        fs::write(wal_path(&fx.src.db), &shorter).unwrap();
        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert_eq!(r.wal_bytes, shorter.len() as u64);
        assert_eq!(digest(&fx.dst.wal()), shorter);
    }

    #[test]
    fn missing_wal_clears_snapshot_wal() {
        let fx = build(&[7u8; PAGE_SIZE], Some(&wal_with_salt(3, 32)));
        let mut state = SnapshotState::default();
        refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(fx.dst.wal().exists());

        fs::remove_file(wal_path(&fx.src.db)).unwrap();
        let r = refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        assert!(!r.full_copy);
        assert!(!fx.dst.wal().exists());
        assert_eq!(r.wal_bytes, 0);
    }

    #[test]
    fn source_files_are_never_modified() {
        let fx = build(&[9; 128], Some(&wal_with_salt(4, 40)));
        let before = (digest(&fx.src.db), digest(&wal_path(&fx.src.db)));
        let mut state = SnapshotState::default();
        refresh(&fx.src, &fx.dst, false, &mut state).unwrap();
        refresh(&fx.src, &fx.dst, true, &mut state).unwrap();
        let after = (digest(&fx.src.db), digest(&wal_path(&fx.src.db)));
        assert_eq!(before, after);
    }

    #[test]
    #[cfg(windows)]
    fn source_handles_are_open_read_only() {
        let fx = build(&[3; 32], None);
        let mut f = open_source_readonly(&fx.src.db).unwrap();
        assert!(f.write_all(&[0]).is_err());
        f.seek(SeekFrom::Start(0)).unwrap();
        assert!(f.set_len(1).is_err());
    }

    #[test]
    fn missing_source_is_reported_clearly() {
        let dir = tempfile::tempdir().unwrap();
        let fx = Fixture {
            src: NtDbPaths { db: dir.path().join("src").join("nt_msg.db") },
            dst: SnapshotPaths { db: dir.path().join("snap").join("nt_msg.db") },
            _dir: dir,
        };
        let mut state = SnapshotState::default();
        let err = refresh(&fx.src, &fx.dst, false, &mut state).unwrap_err();
        assert!(matches!(err, CoreError::DbNotFound(_)), "{err:?}");
    }
}

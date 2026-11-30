//! Opening snapshot copies with SQLCipher.
//!
//! The cipher parameters below are fixed by NTQQ (page size 4096, 4000 KDF
//! iterations, HMAC-SHA1 over SHA512-derived keys). The *shape* of the key
//! material has varied between QQ builds, so instead of assuming one, every
//! known form is tried in turn until page 1 decrypts and `sqlite_master` can be
//! read. The winning form is remembered per database.
//!
//! Every connection here is opened read-only: a snapshot is ours, but letting
//! SQLite checkpoint or rewrite it would break the consistency guarantees the
//! snapshot module relies on.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};

/// Must be issued before `PRAGMA key`.
pub const PRAGMA_PAGE_SIZE: &str = "PRAGMA cipher_page_size = 4096;";
/// Must follow `PRAGMA key` (they only take effect for the first key use).
pub const PRAGMAS_AFTER_KEY: &[&str] = &[
    "PRAGMA kdf_iter = 4000;",
    "PRAGMA cipher_hmac_algorithm = HMAC_SHA1;",
    "PRAGMA cipher_kdf_algorithm = PBKDF2_HMAC_SHA512;",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyForm {
    /// `x'<key><salt>'` plus the NTQQ cipher parameters (seen on QQ 9.9.35).
    RawKeySaltSha1,
    /// `x'<key><salt>'` with SQLCipher defaults.
    RawKeySalt,
    /// `x'<key>'`; the salt is taken from the file header.
    RawKeyOnly,
    /// The key used as a passphrase, plus the NTQQ cipher parameters.
    Passphrase,
}

impl KeyForm {
    /// Order in which forms are attempted; most likely first.
    pub const ALL: [KeyForm; 4] = [
        KeyForm::RawKeySaltSha1,
        KeyForm::RawKeySalt,
        KeyForm::RawKeyOnly,
        KeyForm::Passphrase,
    ];

    fn key_statement(self, key_hex: &str, salt_hex: &str) -> String {
        match self {
            KeyForm::RawKeySaltSha1 | KeyForm::RawKeySalt => {
                format!("PRAGMA key = \"x'{key_hex}{salt_hex}'\";")
            }
            KeyForm::RawKeyOnly => format!("PRAGMA key = \"x'{key_hex}'\";"),
            KeyForm::Passphrase => format!("PRAGMA key = '{key_hex}';"),
        }
    }

    fn needs_nt_params(self) -> bool {
        matches!(self, KeyForm::RawKeySaltSha1 | KeyForm::Passphrase)
    }
}

/// Key material for one database. `form` is filled in by [`probe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbCredential {
    pub key_hex: String,
    pub salt_hex: String,
    #[serde(default)]
    pub form: Option<KeyForm>,
}

impl DbCredential {
    pub fn new(key_hex: String, salt_hex: String) -> Self {
        Self { key_hex, salt_hex, form: None }
    }
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn open_base(path: &Path) -> CoreResult<Connection> {
    if !path.exists() {
        return Err(CoreError::DbNotFound(path.display().to_string()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| CoreError::Cipher(format!("无法打开副本 {}：{e}", path.display())))?;
    conn.execute_batch(PRAGMA_PAGE_SIZE)
        .map_err(|e| CoreError::Cipher(format!("设置页大小失败：{e}")))?;
    Ok(conn)
}

/// One attempt: open, unlock with `form`, and force the first page read.
fn try_form(path: &Path, key_hex: &str, salt_hex: &str, form: KeyForm) -> Option<Connection> {
    let conn = open_base(path).ok()?;
    conn.execute_batch(&form.key_statement(key_hex, salt_hex)).ok()?;
    if form.needs_nt_params() {
        for p in PRAGMAS_AFTER_KEY {
            conn.execute_batch(p).ok()?;
        }
    }
    // Decrypts page 1; a wrong key fails here with "file is not a database".
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(())).ok()?;
    Some(conn)
}

fn attempt_all_forms(path: &Path, cred: &DbCredential, file_salt: &str) -> Option<(Connection, DbCredential)> {
    if !is_hex(&cred.key_hex, 64) {
        return None;
    }
    let salt = if is_hex(&cred.salt_hex, 32) { cred.salt_hex.as_str() } else { file_salt };
    KeyForm::ALL.into_iter().find_map(|form| {
        let conn = try_form(path, &cred.key_hex.to_ascii_lowercase(), &salt.to_ascii_lowercase(), form)?;
        Some((
            conn,
            DbCredential {
                key_hex: cred.key_hex.to_ascii_lowercase(),
                salt_hex: salt.to_ascii_lowercase(),
                form: Some(form),
            },
        ))
    })
}

/// Salt of a snapshot copy. Snapshots have the 1024-byte header removed, so
/// unlike the original file (`keyfind::read_db_salt`) the salt is at offset 0.
fn file_salt(path: &Path) -> CoreResult<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .map_err(|_| CoreError::DbNotFound(path.display().to_string()))?;
    let mut salt = [0u8; 16];
    file.read_exact(&mut salt)
        .map_err(|e| CoreError::Cipher(format!("快照 {} 无法读取：{e}", path.display())))?;
    Ok(crate::keyfind::hex(&salt))
}

/// Open `path` with the first credential and key form that works.
///
/// Candidates are tried in order, each with every form in [`KeyForm::ALL`].
/// A candidate without a usable salt falls back to the salt in the file header.
pub fn probe(path: &Path, candidates: &[DbCredential]) -> CoreResult<(Connection, DbCredential)> {
    if candidates.is_empty() {
        return Err(CoreError::KeyNotFound);
    }
    let salt = file_salt(path)?;
    let mut usable = 0usize;
    for cred in candidates {
        if is_hex(&cred.key_hex, 64) {
            usable += 1;
        }
        if let Some(found) = attempt_all_forms(path, cred, &salt) {
            return Ok(found);
        }
    }
    Err(CoreError::KeyRejected(format!(
        "尝试了 {} 个候选密钥，均无法解密 {}",
        usable,
        path.display()
    )))
}

/// Open a snapshot with a credential whose form is already known.
pub fn open(path: &Path, cred: &DbCredential) -> CoreResult<(Connection, DbCredential)> {
    let Some(form) = cred.form else {
        return probe(path, std::slice::from_ref(cred));
    };
    let salt = file_salt(path)?;
    attempt_all_forms(path, cred, &salt)
        .filter(|(_, used)| used.form == Some(form))
        .ok_or_else(|| {
            CoreError::KeyRejected(format!(
                "缓存的密钥无法再解密 {}，请重新提取",
                path.display()
            ))
        })
}

/// Cheap check that a credential still decrypts `path`.
pub fn verify(path: &Path, cred: &DbCredential) -> bool {
    open(path, cred).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn a_header_prefixed_file_cannot_be_opened_directly() {
        // Documents why the snapshot must strip the header first.
        let dir = tempfile::tempdir().unwrap();
        let (snapshot, cred) = ntqq_db(dir.path(), b"x");
        let mut prefixed = vec![0xCDu8; crate::keyfind::NT_HEADER_SIZE as usize];
        prefixed.extend_from_slice(&std::fs::read(&snapshot).unwrap());
        let path = dir.path().join("prefixed.db");
        std::fs::write(&path, &prefixed).unwrap();
        assert!(matches!(probe(&path, std::slice::from_ref(&cred)), Err(CoreError::KeyRejected(_))));
    }

    /// Build a database with NTQQ's cipher parameters, as a snapshot would hold it.
    fn ntqq_db(dir: &Path, payload: &[u8]) -> (std::path::PathBuf, DbCredential) {
        let raw = dir.join("raw.db");
        let key: Vec<u8> = (0u8..32).collect();
        let salt: Vec<u8> = (0x40u8..0x50).collect();
        let (key_hex, salt_hex) = (hex(&key), hex(&salt));
        let conn = Connection::open(&raw).unwrap();
        conn.execute_batch(PRAGMA_PAGE_SIZE).unwrap();
        conn.execute_batch(&format!("PRAGMA key = \"x'{key_hex}{salt_hex}'\";")).unwrap();
        for p in PRAGMAS_AFTER_KEY {
            conn.execute_batch(p).unwrap();
        }
        conn.execute_batch(&format!(
            "CREATE TABLE t(x BLOB); INSERT INTO t VALUES (x'{}');",
            hex(payload)
        ))
        .unwrap();
        conn.close().unwrap();

        // QQ prefixes its file with a 1024-byte header. The snapshot module
        // strips it before handing a copy to this module, so what gets opened
        // here is that header-less copy.
        let final_path = dir.join("nt_msg.db");
        std::fs::rename(&raw, &final_path).unwrap();
        let cred = DbCredential {
            key_hex,
            salt_hex,
            form: Some(KeyForm::RawKeySaltSha1),
        };
        (final_path, cred)
    }

    #[test]
    fn opens_ntqq_layout_with_known_form() {
        let dir = tempfile::tempdir().unwrap();
        let (path, cred) = ntqq_db(dir.path(), b"hello snapshot");
        let (conn, used) = open(&path, &cred).unwrap();
        assert_eq!(used.form, Some(KeyForm::RawKeySaltSha1));
        let blob: Vec<u8> = conn.query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(blob, b"hello snapshot");
    }

    #[test]
    fn probe_recovers_form_when_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut cred) = ntqq_db(dir.path(), b"payload");
        cred.form = None;
        let (_, found) = probe(&path, &[cred]).unwrap();
        assert_eq!(found.form, Some(KeyForm::RawKeySaltSha1));
    }

    #[test]
    fn probe_uses_file_salt_when_candidate_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut cred) = ntqq_db(dir.path(), b"payload");
        cred.salt_hex.clear();
        cred.form = None;
        let (_, found) = probe(&path, &[cred]).unwrap();
        assert_eq!(found.form, Some(KeyForm::RawKeySaltSha1));
        assert_eq!(found.salt_hex, "404142434445464748494a4b4c4d4e4f");
    }

    #[test]
    fn wrong_or_malformed_keys_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = ntqq_db(dir.path(), b"secret");
        let bad = DbCredential::new("00".repeat(32), "11".repeat(16));
        let malformed = DbCredential::new("zz".into(), String::new());
        assert!(matches!(probe(&path, &[bad.clone()]), Err(CoreError::KeyRejected(_))));
        assert!(matches!(probe(&path, &[malformed, bad]), Err(CoreError::KeyRejected(_))));
        assert!(matches!(probe(&path, &[]), Err(CoreError::KeyNotFound)));
    }

    #[test]
    fn snapshot_is_opened_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let (path, cred) = ntqq_db(dir.path(), b"immutable");
        let before = std::fs::read(&path).unwrap();
        let (conn, _) = open(&path, &cred).unwrap();
        assert!(conn.is_readonly("main").unwrap());
        assert!(conn.execute_batch("INSERT INTO t VALUES (x'00')").is_err());
        drop(conn);
        assert_eq!(before, std::fs::read(&path).unwrap());
    }
}

//! Secrets at rest, wrapped for the current Windows user with DPAPI.
//!
//! The database key and the archive's master key are too sensitive to keep in
//! plain files. DPAPI ties the ciphertext to this Windows user account: the
//! blobs are useless when copied elsewhere, and no password needs to be stored
//! or asked for.

use std::path::PathBuf;

use crate::error::{CoreError, CoreResult};

/// Extra context mixed into every blob, so only this application can unwrap them.
const ENTROPY: &[u8] = b"QQ-plus secret store v1";

#[cfg(windows)]
mod dpapi {
    use super::ENTROPY;
    use crate::error::{win_err, CoreError, CoreResult};
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len().try_into().unwrap_or(u32::MAX),
            pbData: data.as_ptr() as *mut u8,
        }
    }

    /// Take ownership of a DPAPI-allocated buffer.
    unsafe fn take(out: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        }
        bytes
    }

    pub fn protect(plain: &[u8]) -> CoreResult<Vec<u8>> {
        if plain.is_empty() {
            return Err(CoreError::Config("拒绝加密空数据".into()));
        }
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            win_err(CryptProtectData(
                &input,
                windows::core::PCWSTR::null(),
                Some(&entropy),
                None,
                None,
                Default::default(),
                &mut out,
            ))?;
        }
        Ok(unsafe { take(&out) })
    }

    pub fn unprotect(cipher: &[u8]) -> CoreResult<Vec<u8>> {
        let input = blob(cipher);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            win_err(CryptUnprotectData(
                &input,
                None,
                Some(&entropy),
                None,
                None,
                Default::default(),
                &mut out,
            ))
            .map_err(|e| CoreError::Config(format!("无法解密本机保存的密钥（可能来自其他 Windows 账户）：{e}")))?;
        }
        Ok(unsafe { take(&out) })
    }
}

#[cfg(windows)]
pub use dpapi::{protect, unprotect};

#[cfg(not(windows))]
pub fn protect(_plain: &[u8]) -> CoreResult<Vec<u8>> {
    Err(CoreError::Config("仅支持 Windows 的 DPAPI 密钥保护".into()))
}

#[cfg(not(windows))]
pub fn unprotect(_cipher: &[u8]) -> CoreResult<Vec<u8>> {
    Err(CoreError::Config("仅支持 Windows 的 DPAPI 密钥保护".into()))
}

/// `dir`-based store of DPAPI-wrapped secrets, one file per name.
#[derive(Debug, Clone)]
pub struct SecretStore {
    dir: PathBuf,
}

impl SecretStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.dpapi"))
    }

    /// Wrap `plain` for this user and write it atomically.
    pub fn save(&self, name: &str, plain: &[u8]) -> CoreResult<()> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| CoreError::Config(format!("无法创建密钥目录：{e}")))?;
        let wrapped = protect(plain)?;
        let final_path = self.file(name);
        let tmp = PathBuf::from(format!("{}.tmp", final_path.display()));
        std::fs::write(&tmp, &wrapped)
            .and_then(|()| std::fs::rename(&tmp, &final_path))
            .map_err(|e| CoreError::Config(format!("无法保存密钥：{e}")))?;
        Ok(())
    }

    /// `Ok(None)` when nothing is stored under `name` yet.
    pub fn load(&self, name: &str) -> CoreResult<Option<Vec<u8>>> {
        match std::fs::read(self.file(name)) {
            Ok(blob) => unprotect(&blob).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CoreError::Config(format!("无法读取密钥：{e}"))),
        }
    }

    pub fn remove(&self, name: &str) -> bool {
        std::fs::remove_file(self.file(name)).is_ok()
    }

    pub fn exists(&self, name: &str) -> bool {
        self.file(name).exists()
    }
}

pub fn key_file_name(account: &str) -> String {
    format!("db-key-{account}")
}

pub const ARCHIVE_KEY: &str = "archive-key";

/// 32 cryptographically random bytes for the archive's SQLCipher key.
pub fn generate_archive_key() -> CoreResult<Vec<u8>> {
    let mut key = vec![0u8; 32];
    getrandom::getrandom(&mut key).map_err(|e| CoreError::Config(format!("无法生成随机密钥：{e}")))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn roundtrip_is_bound_to_this_user() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path());
        assert!(store.load("k").unwrap().is_none());

        let secret = b"the quick brown fox".to_vec();
        store.save("k", &secret).unwrap();
        assert!(store.exists("k"));
        assert_eq!(store.load("k").unwrap().as_deref(), Some(secret.as_slice()));

        // what is on disk is not the plaintext
        let on_disk = std::fs::read(dir.path().join("k.dpapi")).unwrap();
        assert!(!on_disk.windows(secret.len()).any(|w| w == secret.as_slice()));

        assert!(store.remove("k"));
        assert!(store.load("k").unwrap().is_none());
    }

    #[test]
    #[cfg(windows)]
    fn blobs_cannot_be_unwrapped_without_the_app_entropy() {
        use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
        let plain = b"plain";
        let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(&input, windows::core::PCWSTR::null(), None, None, None, Default::default(), &mut out).unwrap();
        }
        let raw = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out.pbData as *mut _)));
        }
        assert!(unprotect(&raw).is_err());
    }

    #[test]
    fn archive_key_has_sqlcipher_size() {
        let a = generate_archive_key().unwrap();
        let b = generate_archive_key().unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(protect(&[]).is_err());
    }

    #[test]
    fn key_file_names_are_derived_from_the_account() {
        assert_eq!(key_file_name("123456"), "db-key-123456");
    }
}

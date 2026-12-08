//! Preserve the bytes of image messages before QQ can drop them.
//!
//! QQ keeps pictures in `<Tencent Files>/<account>/nt_qq/nt_data/Pic/<month>/
//! {Ori,Thumb}/<md5>.<ext>`. The message row only carries an upper-case MD5
//! file name (45402) and sometimes an absolute path (45812). Both disappear or
//! rot when a message is revoked, so every image we archive is copied into our
//! own `media/` folder and `local_path` is rewritten to that durable copy.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::model::{file_extension, RecalledContent};

/// Lower-case MD5 stem shared by `<md5>.png`, `<md5>_720.jpg`, `<md5>_0.gif`…
fn md5_stem(name: &str) -> Option<String> {
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    let base = stem.split('_').next().unwrap_or(stem);
    if base.len() == 32 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(base.to_ascii_lowercase())
    } else {
        None
    }
}

fn fnv(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|it| it.flatten().filter(|e| e.path().is_file()).map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn dirs_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|it| it.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// Cache layouts differ: `Pic/<month>/Ori`, `File/Thumb`, `Video/<month>/Ori`,
/// `Ptt/<month>/Ori`. A shallow recursive walk covers all of them.
fn walk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                out.push(path);
            } else if path.is_dir() {
                walk_files(&path, depth - 1, out);
            }
        }
    }
}

pub fn image_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        _ => "image/png",
    }
}

/// Minimal base64, used for both the UI and self-contained HTML exports.
pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let word = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((word >> 18) & 63) as usize] as char);
        out.push(TABLE[((word >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((word >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(word & 63) as usize] as char } else { '=' });
    }
    out
}

/// Per-account index of QQ's caches plus a durable copy directory.
pub struct MediaStore {
    media_dir: PathBuf,
    picture_roots: Vec<PathBuf>,
    /// File / Video / Ptt caches, for exporting non-image attachments.
    asset_roots: Vec<PathBuf>,
    /// MD5 -> picture candidates, originals first and larger files preferred.
    index: HashMap<String, Vec<PathBuf>>,
    /// `md5:<stem>` or `name:<lower-case file name>` -> `(size, path)` candidates,
    /// largest first. Sizes are captured during the walk so lookups never stat.
    assets: HashMap<String, Vec<(u64, PathBuf)>>,
    /// Separate throttles: a missing picture is common, a full asset walk is not.
    pictures_scanned: Instant,
    assets_scanned: Instant,
}

impl MediaStore {
    pub fn new(app_root: &Path, qq_db: &Path) -> Self {
        let media_dir = app_root.join("media");
        let _ = fs::create_dir_all(&media_dir);
        let mut picture_roots = Vec::new();
        let mut asset_roots = Vec::new();
        let mut tencent_root: Option<PathBuf> = None;

        // `<root>/<account>/nt_qq/nt_db/nt_msg.db`
        if let Some(nt_db) = qq_db.parent() {
            if let Some(nt_qq) = nt_db.parent() {
                let own = nt_qq.join("nt_data").join("Pic");
                if own.is_dir() {
                    picture_roots.push(own);
                }
                if let Some(root) = nt_qq.parent().and_then(Path::parent) {
                    tencent_root = Some(root.to_path_buf());
                }
            }
        }
        // Covers pictures and attachments cached by any logged-in account.
        if let Some(root) = tencent_root {
            for account_dir in dirs_in(&root) {
                let data = account_dir.join("nt_qq").join("nt_data");
                let pic = data.join("Pic");
                if pic.is_dir() && !picture_roots.contains(&pic) {
                    picture_roots.push(pic.clone());
                }
                for sub in ["Pic", "File", "Video", "Ptt"] {
                    let dir = data.join(sub);
                    if dir.is_dir() && !asset_roots.contains(&dir) {
                        asset_roots.push(dir);
                    }
                }
            }
            let global = root.join("nt_qq").join("global").join("nt_data").join("Pic");
            if global.is_dir() && !picture_roots.contains(&global) {
                picture_roots.push(global);
            }
        }

        let mut store = Self {
            media_dir,
            picture_roots,
            asset_roots,
            index: HashMap::new(),
            assets: HashMap::new(),
            pictures_scanned: Instant::now(),
            assets_scanned: Instant::now(),
        };
        store.reindex_pictures();
        store.reindex_assets();
        store
    }

    /// Pictures only: `Pic/<month>/{Ori,Thumb}`. This is the cheap index.
    fn reindex_pictures(&mut self) {
        let mut scored: HashMap<String, Vec<(u8, u64, PathBuf)>> = HashMap::new();
        for root in &self.picture_roots {
            for month in dirs_in(root) {
                for (sub, rank) in [("Ori", 0u8), ("Thumb", 1u8)] {
                    for file in files_in(&month.join(sub)) {
                        let Some(name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
                        let Some(md5) = md5_stem(&name) else { continue };
                        let len = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                        if len == 0 {
                            continue;
                        }
                        // `Ori` beats `Thumb/_720`, which beats the tiny `_0`.
                        let priority = if rank == 1 && !name.contains("_720") { 2 } else { rank };
                        scored.entry(md5).or_default().push((priority, len, file));
                    }
                }
            }
        }
        self.index.clear();
        for (key, mut list) in scored {
            list.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            self.index.insert(key, list.into_iter().map(|(_, _, p)| p).collect());
        }
        self.pictures_scanned = Instant::now();
    }

    /// Attachments live in `File/`, `Video/` and `Ptt/`; a deeper walk that we
    /// only do at start-up and, rarely, after a lookup miss.
    fn reindex_assets(&mut self) {
        self.assets.clear();
        for root in self.asset_roots.iter().chain(self.picture_roots.iter()) {
            let mut files = Vec::new();
            walk_files(root, 4, &mut files);
            for file in files {
                let size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                if size == 0 {
                    continue;
                }
                let Some(name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
                self.assets
                    .entry(format!("name:{}", name.to_ascii_lowercase()))
                    .or_default()
                    .push((size, file.clone()));
                if let Some(stem) = md5_stem(&name) {
                    self.assets.entry(format!("md5:{stem}")).or_default().push((size, file));
                }
            }
        }
        for list in self.assets.values_mut() {
            list.sort_by(|a, b| b.0.cmp(&a.0));
        }
        self.assets_scanned = Instant::now();
    }

    /// Find a cached picture, video, file thumbnail or voice clip by name.
    /// Larger candidates come first; an exact size match wins when given.
    pub fn find_asset(&self, name: &str, expected_size: Option<i64>) -> Option<&Path> {
        let mut keys = vec![format!("name:{}", name.to_ascii_lowercase())];
        if let Some(stem) = md5_stem(name) {
            keys.push(format!("md5:{stem}"));
        }
        for key in &keys {
            let Some(list) = self.assets.get(key) else { continue };
            if let Some(size) = expected_size {
                if let Some((_, path)) = list.iter().find(|(len, _)| *len as i64 == size) {
                    return Some(path.as_path());
                }
            }
            if let Some((_, path)) = list.first() {
                return Some(path.as_path());
            }
        }
        None
    }

    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    pub fn indexed(&self) -> usize {
        self.index.len()
    }

    /// Copy one image, video or file into our own directory, then point
    /// `local_path` at the copy. Safe to call repeatedly, and a second picture
    /// with the same stem never overwrites the first.
    pub fn preserve(&mut self, content: &mut RecalledContent) -> bool {
        let (file_name, local_path, expected_size, is_picture) = match content {
            RecalledContent::Image { file_name, local_path } => (file_name.clone(), local_path, None, true),
            RecalledContent::Video { file_name, local_path } => (file_name.clone(), local_path, None, false),
            RecalledContent::File { file_name, size, local_path } => (file_name.clone(), local_path, *size, false),
            _ => return false,
        };
        if let Some(existing) = local_path.as_deref() {
            if Path::new(existing).starts_with(&self.media_dir) {
                return true;
            }
            if let Some(relocated) = self
                .media_dir
                .parent()
                .and_then(|app_root| resolve_preserved(app_root, existing))
            {
                *local_path = Some(relocated.to_string_lossy().into_owned());
                return true;
            }
        }

        let name = file_name.unwrap_or_default();
        let key = md5_stem(&name).unwrap_or_default();
        let mut source = local_path.as_deref().map(PathBuf::from).filter(|p| p.is_file());
        if source.is_none() {
            if is_picture && !key.is_empty() {
                source = self.index.get(&key).and_then(|v| v.first()).cloned();
            }
            if source.is_none() && !name.is_empty() {
                source = self.find_asset(&name, expected_size).map(Path::to_path_buf);
            }
        }
        if source.is_none() {
            // QQ writes cache files asynchronously. Refresh the cheap picture
            // index at most once a minute and the deeper attachment walk every
            // five minutes, instead of re-walking everything on every miss.
            if self.pictures_scanned.elapsed().as_secs() >= 60 {
                self.reindex_pictures();
                if is_picture && !key.is_empty() {
                    source = self.index.get(&key).and_then(|v| v.first()).cloned();
                }
            }
            if source.is_none() && self.assets_scanned.elapsed().as_secs() >= 300 {
                self.reindex_assets();
            }
            if source.is_none() && !name.is_empty() {
                source = self.find_asset(&name, expected_size).map(Path::to_path_buf);
            }
        }
        let Some(src) = source else {
            return false;
        };
        let source_len = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        let mut extension: String = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        if extension.is_empty() {
            extension = file_extension(Some(&name));
        }
        if extension.is_empty() {
            extension = if is_picture { "png".into() } else { "bin".into() };
        }
        let extension = extension.to_ascii_lowercase();
        let stem = if key.is_empty() {
            format!("{:016x}", fnv(local_path.as_deref().unwrap_or(&name)))
        } else {
            key
        };

        let mut destination = None;
        for suffix in 0..16 {
            let candidate = if suffix == 0 {
                self.media_dir.join(format!("{stem}.{extension}"))
            } else {
                self.media_dir.join(format!("{stem}-{suffix}.{extension}"))
            };
            if !candidate.is_file() {
                destination = Some(candidate);
                break;
            }
            if fs::metadata(&candidate).map(|m| m.len()).unwrap_or(0) == source_len {
                destination = Some(candidate);
                break;
            }
        }
        let Some(destination) = destination else {
            return false;
        };
        if !destination.is_file() && fs::copy(&src, &destination).is_err() {
            return false;
        }
        *local_path = Some(destination.to_string_lossy().into_owned());
        true
    }
}

/// Resolve a preserved attachment inside `<app_root>/media`, seamlessly
/// re-anchoring paths stored before the data directory was relocated.
pub fn resolve_preserved(app_root: &Path, stored_path: &str) -> Option<PathBuf> {
    let media_dir = app_root.join("media").canonicalize().ok()?;
    if let Ok(direct) = PathBuf::from(stored_path).canonicalize() {
        if direct.is_file() && direct.starts_with(&media_dir) {
            return Some(direct);
        }
    }
    let name = Path::new(stored_path).file_name()?;
    let candidate = media_dir.join(name).canonicalize().ok()?;
    (candidate.is_file() && candidate.starts_with(&media_dir)).then_some(candidate)
}

/// Update any preserved `local_path` inside `content` if its file moved to the
/// current `<app_root>/media` folder.
pub fn reanchor_content(app_root: &Path, content: &mut RecalledContent) {
    let local_path = match content {
        RecalledContent::Image { local_path, .. }
        | RecalledContent::Video { local_path, .. }
        | RecalledContent::File { local_path, .. } => local_path,
        _ => return,
    };
    if let Some(stored) = local_path.as_deref() {
        if let Some(resolved) = resolve_preserved(app_root, stored) {
            *local_path = Some(resolved.to_string_lossy().into_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        let qq = dir.path().join("Tencent Files/10001/nt_qq/nt_db/nt_msg.db");
        fs::create_dir_all(qq.parent().unwrap()).unwrap();
        fs::write(&qq, b"db").unwrap();
        let pic = qq.parent().unwrap().parent().unwrap().join("nt_data/Pic/2026-11/Ori");
        fs::create_dir_all(&pic).unwrap();
        let md5 = "24d3f703e9e4b6340a1d4179cb9f7722";
        fs::write(pic.join(format!("{md5}.png")), b"PNGDATA-ORIGINAL").unwrap();
        let thumb = pic.parent().unwrap().parent().unwrap().join("Thumb");
        fs::create_dir_all(&thumb).unwrap();
        fs::write(thumb.join(format!("{md5}_0.png")), b"tiny").unwrap();
        (dir, app, qq)
    }

    #[test]
    fn md5_names_are_normalised() {
        assert_eq!(md5_stem("24D3F703E9E4B6340A1D4179CB9F7722.PNG"), Some("24d3f703e9e4b6340a1d4179cb9f7722".into()));
        assert_eq!(md5_stem("24d3f703e9e4b6340a1d4179cb9f7722_720.jpg"), Some("24d3f703e9e4b6340a1d4179cb9f7722".into()));
        assert_eq!(md5_stem("photo.png"), None);
    }

    #[test]
    fn preserves_the_original_and_rewrites_the_path() {
        let (_dir, app, qq) = fixture();
        let mut store = MediaStore::new(&app, &qq);
        assert_eq!(store.indexed(), 1);
        let mut content = RecalledContent::Image {
            file_name: Some("24D3F703E9E4B6340A1D4179CB9F7722.png".into()),
            local_path: None,
        };
        assert!(store.preserve(&mut content));
        let before = {
            let RecalledContent::Image { local_path, .. } = &content else { panic!("shape") };
            let kept = PathBuf::from(local_path.as_deref().unwrap());
            assert!(kept.starts_with(store.media_dir()));
            assert_eq!(fs::read(&kept).unwrap(), b"PNGDATA-ORIGINAL");
            kept
        };
        // Idempotent: a second call keeps the same copy.
        assert!(store.preserve(&mut content));
        let RecalledContent::Image { local_path, .. } = &content else { panic!("shape") };
        assert_eq!(PathBuf::from(local_path.as_deref().unwrap()), before);
    }

    #[test]
    fn an_existing_local_path_wins_and_is_copied() {
        let (dir, app, qq) = fixture();
        let direct = dir.path().join("direct.jpg");
        fs::write(&direct, b"JPEG").unwrap();
        let mut store = MediaStore::new(&app, &qq);
        let mut content = RecalledContent::Image {
            file_name: Some("other.jpg".into()),
            local_path: Some(direct.to_string_lossy().into_owned()),
        };
        assert!(store.preserve(&mut content));
        let RecalledContent::Image { local_path, .. } = &content else { panic!("shape") };
        assert_eq!(fs::read(PathBuf::from(local_path.as_deref().unwrap())).unwrap(), b"JPEG");
    }

    #[test]
    fn missing_pictures_are_reported_without_touching_content() {
        let (_dir, app, qq) = fixture();
        let mut store = MediaStore::new(&app, &qq);
        let mut content = RecalledContent::Image {
            file_name: Some("00000000000000000000000000000000.png".into()),
            local_path: None,
        };
        assert!(!store.preserve(&mut content));
    }

    #[test]
    fn video_and_file_attachments_are_preserved_once() {
        let (_dir, app, qq) = fixture();
        let files = qq.parent().unwrap().parent().unwrap().join("nt_data/File/2026-12");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("slides.pptx"), b"PPTX-BYTES").unwrap();
        fs::write(files.join("notes.md"), b"# markdown").unwrap();
        let mut store = MediaStore::new(&app, &qq);

        let mut pptx = RecalledContent::File {
            file_name: Some("slides.pptx".into()),
            size: None,
            local_path: None,
        };
        let mut markdown = RecalledContent::File {
            file_name: Some("notes.md".into()),
            size: None,
            local_path: None,
        };
        assert!(store.preserve(&mut pptx), "pptx cache file must be found");
        assert!(store.preserve(&mut markdown), "markdown cache file must be found");

        let path_of = |c: &RecalledContent| match c {
            RecalledContent::File { local_path: Some(p), .. } => PathBuf::from(p),
            _ => panic!("shape"),
        };
        let first = path_of(&pptx);
        let second = path_of(&markdown);
        assert_ne!(first, second, "two attachments must not share one copy");
        assert_eq!(fs::read(&first).unwrap(), b"PPTX-BYTES");
        assert_eq!(fs::read(&second).unwrap(), b"# markdown");
        assert!(first.starts_with(store.media_dir()));

        // A second call is idempotent and does not create another copy.
        assert!(store.preserve(&mut pptx));
        assert_eq!(path_of(&pptx), first);
    }

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
    }

    #[test]
    fn resolve_preserved_reanchors_moved_media_and_blocks_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let old_app = dir.path().join("old-app");
        let new_app = dir.path().join("new-app");
        let media_dir = new_app.join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let file_name = "24d3f703e9e4b6340a1d4179cb9f7722.png";
        fs::write(media_dir.join(file_name), b"PNG").unwrap();
        let outside = new_app.join("secret.txt");
        fs::write(&outside, b"TOP-SECRET").unwrap();

        let stored_old = old_app.join("media").join(file_name);
        let resolved = resolve_preserved(&new_app, &stored_old.to_string_lossy()).unwrap();
        assert_eq!(resolved, media_dir.join(file_name).canonicalize().unwrap());

        // Traversal outside `media/` must never resolve, even via direct canonicalize.
        assert!(resolve_preserved(&new_app, &outside.to_string_lossy()).is_none());
        let traversal = media_dir.join("..").join("secret.txt");
        assert!(resolve_preserved(&new_app, &traversal.to_string_lossy()).is_none());

        let mut content = RecalledContent::Image {
            file_name: Some(file_name.into()),
            local_path: Some(stored_old.to_string_lossy().into_owned()),
        };
        reanchor_content(&new_app, &mut content);
        let RecalledContent::Image { local_path, .. } = content else { panic!("shape") };
        assert_eq!(PathBuf::from(local_path.unwrap()), resolved);
    }
}

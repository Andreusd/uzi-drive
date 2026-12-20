//! Secure path-jailed file explorer operations for UziDrive Web.

use crate::config::DriveConfig;
use crate::controller::find_active_mountpoint;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const SYSTEM_HIDDEN_NAMES: &[&str] = &[
    "$RECYCLE.BIN",
    "System Volume Information",
    "Autorun.inf",
    "autorun.inf",
    ".VolumeIcon.icns",
    ".VolumeIcon.ico",
    ".dropbox.device",
    "Thumbs.db",
    "desktop.ini",
];

const IMAGE_EXTS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".svg", ".bmp", ".ico", ".avif",
];
const VIDEO_EXTS: &[&str] = &[".mp4", ".webm", ".mkv", ".mov", ".avi", ".m4v", ".ogv"];
const AUDIO_EXTS: &[&str] = &[".mp3", ".flac", ".wav", ".ogg", ".m4a", ".aac", ".opus"];
const TEXT_EXTS: &[&str] = &[
    ".txt", ".md", ".json", ".yaml", ".yml", ".toml", ".ini", ".cfg", ".conf", ".log", ".csv",
    ".xml", ".html", ".css", ".js", ".ts", ".tsx", ".jsx", ".py", ".sh", ".bash", ".srt", ".vtt",
    ".nfo", ".sub", ".rs",
];
const PDF_EXTS: &[&str] = &[".pdf"];
const ARCHIVE_EXTS: &[&str] = &[".zip", ".tar", ".gz", ".bz2", ".xz", ".7z", ".rar"];

#[derive(Debug, Clone)]
pub struct FileAccessError {
    pub status_code: u16,
    pub detail: String,
}

impl FileAccessError {
    pub fn new(status_code: u16, detail: impl Into<String>) -> Self {
        Self {
            status_code,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for FileAccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}: {}", self.status_code, self.detail)
    }
}

impl std::error::Error for FileAccessError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: f64,
    pub category: String,
    pub mime_type: String,
    pub extension: String,
    pub is_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Breadcrumb {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryListing {
    pub drive_id: String,
    pub drive_name: String,
    pub path: String,
    pub parent: Option<String>,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub total: usize,
    pub folders_count: usize,
    pub files_count: usize,
    pub entries: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchListing {
    pub drive_id: String,
    pub query: String,
    pub base_path: String,
    pub total: usize,
    pub truncated: bool,
    pub entries: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteResult {
    pub deleted: String,
    pub name: String,
    pub was_dir: bool,
}

pub fn classify_file(name: &str, is_dir: bool) -> (&'static str, String, String) {
    if is_dir {
        return ("folder", "inode/directory".to_string(), String::new());
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_lowercase()))
        .unwrap_or_default();

    let mime = mime_guess::from_path(name)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_string();

    if VIDEO_EXTS.contains(&ext.as_str()) {
        return ("video", mime, ext);
    }
    if AUDIO_EXTS.contains(&ext.as_str()) {
        return ("audio", mime, ext);
    }
    if IMAGE_EXTS.contains(&ext.as_str()) {
        return ("image", mime, ext);
    }
    if PDF_EXTS.contains(&ext.as_str()) {
        return ("pdf", "application/pdf".to_string(), ext);
    }
    if TEXT_EXTS.contains(&ext.as_str()) {
        let text_mime = if mime.starts_with("text/") {
            mime
        } else {
            "text/plain".to_string()
        };
        return ("text", text_mime, ext);
    }
    if ARCHIVE_EXTS.contains(&ext.as_str()) {
        return ("archive", mime, ext);
    }
    ("file", mime, ext)
}

pub fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') || SYSTEM_HIDDEN_NAMES.contains(&name)
}

pub fn ensure_writable(cfg: &DriveConfig) -> Result<(), FileAccessError> {
    if cfg.read_only {
        return Err(FileAccessError::new(
            403,
            format!("{} is configured as read-only.", cfg.name),
        ));
    }
    Ok(())
}

pub fn get_mounted_root(cfg: &DriveConfig) -> Result<PathBuf, FileAccessError> {
    if cfg.is_internal() {
        let mnt_path = cfg.expanded_mountpoint();
        if mnt_path.is_empty() || !Path::new(&mnt_path).is_dir() {
            return Err(FileAccessError::new(
                409,
                format!("{} directory '{}' is not available.", cfg.name, mnt_path),
            ));
        }
        return fs::canonicalize(&mnt_path)
            .map_err(|e| FileAccessError::new(500, format!("Cannot access directory: {e}")));
    }

    let mnt = find_active_mountpoint(cfg);
    let Some(mnt_path) = mnt.filter(|m| Path::new(m).is_dir()) else {
        return Err(FileAccessError::new(
            409,
            format!("{} is not mounted. Turn it ON first to browse files.", cfg.name),
        ));
    };
    fs::canonicalize(&mnt_path).map_err(|e| FileAccessError::new(500, format!("Cannot access mountpoint: {e}")))
}

/// Resolve `rel_path` strictly inside `root`, blocking any symlink or `..` traversal.
pub fn resolve_jailed_path(
    root: &Path,
    rel_path: &str,
    must_exist: bool,
) -> Result<PathBuf, FileAccessError> {
    let root_real = fs::canonicalize(root)
        .map_err(|e| FileAccessError::new(500, format!("Drive root inaccessible: {e}")))?;

    let cleaned = rel_path.trim().trim_start_matches('/');
    if cleaned.contains('\0') {
        return Err(FileAccessError::new(400, "Invalid path."));
    }

    // Reject raw '..' segments explicitly before resolution
    let mut parts: Vec<String> = Vec::new();
    for comp in Path::new(cleaned).components() {
        match comp {
            Component::Normal(os) => parts.push(os.to_string_lossy().into_owned()),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                return Err(FileAccessError::new(
                    403,
                    "Access denied: path traversal is not allowed.",
                ));
            }
            Component::Prefix(_) => {
                return Err(FileAccessError::new(400, "Invalid path."));
            }
        }
    }

    let mut candidate = root_real.clone();
    for part in &parts {
        candidate.push(part);
    }

    let resolved = if must_exist {
        if !candidate.exists() {
            return Err(FileAccessError::new(
                404,
                format!("Path not found: /{cleaned}"),
            ));
        }
        fs::canonicalize(&candidate)
            .map_err(|e| FileAccessError::new(404, format!("Path not accessible: {e}")))?
    } else {
        let parent = candidate
            .parent()
            .ok_or_else(|| FileAccessError::new(404, "Parent directory does not exist."))?;
        if !parent.exists() {
            return Err(FileAccessError::new(
                404,
                "Parent directory does not exist.",
            ));
        }
        let parent_real = fs::canonicalize(parent)
            .map_err(|e| FileAccessError::new(404, format!("Parent not accessible: {e}")))?;
        let fname = candidate
            .file_name()
            .ok_or_else(|| FileAccessError::new(400, "Invalid target filename."))?;
        parent_real.join(fname)
    };

    if resolved != root_real && !resolved.starts_with(&root_real) {
        return Err(FileAccessError::new(
            403,
            "Access denied: path escapes drive root.",
        ));
    }

    Ok(resolved)
}

pub fn to_relative_posix(root: &Path, target: &Path) -> String {
    let Ok(rel) = target.strip_prefix(root) else {
        return String::new();
    };
    let s = rel.to_string_lossy().replace('\\', "/");
    if s == "." { String::new() } else { s }
}

pub fn build_entry(root: &Path, full_path: &Path, meta: &Metadata) -> FileEntry {
    let is_dir = meta.is_dir();
    let name = full_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (category, mime_type, extension) = classify_file(&name, is_dir);
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    FileEntry {
        is_hidden: is_hidden_name(&name),
        name,
        path: to_relative_posix(root, full_path),
        is_dir,
        size: if is_dir { 0 } else { meta.len() },
        mtime,
        category: category.to_string(),
        mime_type,
        extension,
    }
}

fn resolve_root(cfg: &DriveConfig, root_override: Option<&Path>) -> Result<PathBuf, FileAccessError> {
    match root_override {
        Some(p) => fs::canonicalize(p)
            .map_err(|e| FileAccessError::new(500, format!("Drive root inaccessible: {e}"))),
        None => get_mounted_root(cfg),
    }
}

pub fn list_directory(
    cfg: &DriveConfig,
    rel_path: &str,
    show_hidden: bool,
    sort_by: &str,
    sort_dir: &str,
    root_override: Option<&Path>,
) -> Result<DirectoryListing, FileAccessError> {
    let root = resolve_root(cfg, root_override)?;
    let target = resolve_jailed_path(&root, rel_path, true)?;
    if !target.is_dir() {
        return Err(FileAccessError::new(
            400,
            "Requested path is not a directory.",
        ));
    }

    let read_dir = fs::read_dir(&target).map_err(|e| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            FileAccessError::new(403, format!("Permission denied: {e}"))
        } else {
            FileAccessError::new(500, format!("Failed to read directory: {e}"))
        }
    })?;

    let mut folders: Vec<FileEntry> = Vec::new();
    let mut files: Vec<FileEntry> = Vec::new();

    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && is_hidden_name(&name) {
            continue;
        }
        // Use symlink_metadata (follow_symlinks=False) just like Python item.stat(follow_symlinks=False)
        let Ok(meta) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        let entry = build_entry(&root, &item.path(), &meta);
        if entry.is_dir {
            folders.push(entry);
        } else {
            files.push(entry);
        }
    }

    let desc = sort_dir.eq_ignore_ascii_case("desc");
    let sort_fn = |a: &FileEntry, b: &FileEntry| {
        let ord = match sort_by {
            "size" => a.size.cmp(&b.size),
            "mtime" => a
                .mtime
                .partial_cmp(&b.mtime)
                .unwrap_or(std::cmp::Ordering::Equal),
            "type" => a
                .category
                .cmp(&b.category)
                .then_with(|| a.extension.cmp(&b.extension))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        if desc { ord.reverse() } else { ord }
    };

    folders.sort_by(sort_fn);
    files.sort_by(sort_fn);

    let folders_count = folders.len();
    let files_count = files.len();
    let mut ordered = Vec::with_capacity(folders_count + files_count);
    ordered.extend(folders);
    ordered.extend(files);

    let rel_cur = to_relative_posix(&root, &target);
    let parent_rel = if target != root {
        target.parent().map(|p| to_relative_posix(&root, p))
    } else {
        None
    };

    let mut breadcrumbs = vec![Breadcrumb {
        name: cfg.name.clone(),
        path: String::new(),
    }];
    if !rel_cur.is_empty() {
        let mut acc = Vec::new();
        for part in rel_cur.split('/') {
            acc.push(part);
            breadcrumbs.push(Breadcrumb {
                name: part.to_string(),
                path: acc.join("/"),
            });
        }
    }

    Ok(DirectoryListing {
        drive_id: cfg.id.clone(),
        drive_name: cfg.name.clone(),
        path: rel_cur,
        parent: parent_rel,
        breadcrumbs,
        total: ordered.len(),
        folders_count,
        files_count,
        entries: ordered,
    })
}

pub fn search_files(
    cfg: &DriveConfig,
    query: &str,
    rel_path: &str,
    show_hidden: bool,
    limit: usize,
    root_override: Option<&Path>,
) -> Result<SearchListing, FileAccessError> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Err(FileAccessError::new(400, "Search query cannot be empty."));
    }

    let root = resolve_root(cfg, root_override)?;
    let start = resolve_jailed_path(&root, rel_path, true)?;
    if !start.is_dir() {
        return Err(FileAccessError::new(
            400,
            "Search root must be a directory.",
        ));
    }

    let mut results: Vec<FileEntry> = Vec::new();
    let mut truncated = false;

    let mut walk_builder = WalkDir::new(&start).min_depth(1);
    if cfg.is_internal() {
        walk_builder = walk_builder.same_file_system(true);
    }
    let walker = walk_builder.into_iter().filter_entry(|e| {
        if show_hidden {
            true
        } else {
            let name = e.file_name().to_string_lossy();
            !is_hidden_name(&name)
        }
    });

    for entry in walker.flatten() {
        let name = entry.file_name().to_string_lossy();
        if !show_hidden && is_hidden_name(&name) {
            continue;
        }
        if name.to_lowercase().contains(&q) {
            let Ok(meta) = fs::metadata(entry.path()) else {
                continue;
            };
            results.push(build_entry(&root, entry.path(), &meta));
            if results.len() >= limit {
                truncated = true;
                break;
            }
        }
    }

    results.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(SearchListing {
        drive_id: cfg.id.clone(),
        query: query.to_string(),
        base_path: to_relative_posix(&root, &start),
        total: results.len(),
        truncated,
        entries: results,
    })
}

pub fn validate_filename(name: &str) -> Result<String, FileAccessError> {
    let cleaned = name.trim();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.contains('\0')
    {
        return Err(FileAccessError::new(400, format!("Invalid name: '{name}'")));
    }
    Ok(cleaned.to_string())
}

pub fn create_folder(
    cfg: &DriveConfig,
    parent_rel: &str,
    name: &str,
    root_override: Option<&Path>,
) -> Result<FileEntry, FileAccessError> {
    ensure_writable(cfg)?;
    let folder_name = validate_filename(name)?;
    let root = resolve_root(cfg, root_override)?;
    let parent = resolve_jailed_path(&root, parent_rel, true)?;
    if !parent.is_dir() {
        return Err(FileAccessError::new(
            400,
            "Parent path is not a directory.",
        ));
    }

    let parent_posix = to_relative_posix(&root, &parent);
    let target_rel = if parent_posix.is_empty() {
        folder_name.clone()
    } else {
        format!("{parent_posix}/{folder_name}")
    };
    let new_dir = resolve_jailed_path(&root, &target_rel, false)?;
    if new_dir.exists() {
        return Err(FileAccessError::new(
            409,
            format!("'{folder_name}' already exists."),
        ));
    }
    fs::create_dir(&new_dir)
        .map_err(|e| FileAccessError::new(500, format!("Failed to create folder: {e}")))?;
    let meta = fs::metadata(&new_dir)
        .map_err(|e| FileAccessError::new(500, format!("Failed to stat created folder: {e}")))?;
    Ok(build_entry(&root, &new_dir, &meta))
}

pub fn rename_or_move(
    cfg: &DriveConfig,
    rel_path: &str,
    new_name: Option<&str>,
    dest_dir_rel: Option<&str>,
    root_override: Option<&Path>,
) -> Result<FileEntry, FileAccessError> {
    ensure_writable(cfg)?;
    let root = resolve_root(cfg, root_override)?;
    let src = resolve_jailed_path(&root, rel_path, true)?;
    if src == root {
        return Err(FileAccessError::new(
            400,
            "Cannot rename or move the drive root.",
        ));
    }

    let target_dir = match dest_dir_rel {
        Some(d) => resolve_jailed_path(&root, d, true)?,
        None => src
            .parent()
            .ok_or_else(|| FileAccessError::new(400, "Source has no parent directory."))?
            .to_path_buf(),
    };
    if !target_dir.is_dir() {
        return Err(FileAccessError::new(
            400,
            "Destination must be a directory.",
        ));
    }

    let final_name = match new_name {
        Some(n) => validate_filename(n)?,
        None => src
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| FileAccessError::new(400, "Invalid source filename."))?,
    };

    let target_dir_posix = to_relative_posix(&root, &target_dir);
    let dest_rel = if target_dir_posix.is_empty() {
        final_name.clone()
    } else {
        format!("{target_dir_posix}/{final_name}")
    };
    let dest = resolve_jailed_path(&root, &dest_rel, false)?;

    if dest == src {
        let meta = fs::metadata(&src)
            .map_err(|e| FileAccessError::new(500, format!("Failed to stat path: {e}")))?;
        return Ok(build_entry(&root, &src, &meta));
    }
    if dest.exists() {
        return Err(FileAccessError::new(
            409,
            format!("Destination '{final_name}' already exists."),
        ));
    }
    if src.is_dir() && dest.starts_with(&src) {
        return Err(FileAccessError::new(
            400,
            "Cannot move a folder inside itself.",
        ));
    }

    fs::rename(&src, &dest)
        .map_err(|e| FileAccessError::new(500, format!("Failed to rename/move: {e}")))?;
    let meta = fs::metadata(&dest)
        .map_err(|e| FileAccessError::new(500, format!("Failed to stat moved entry: {e}")))?;
    Ok(build_entry(&root, &dest, &meta))
}

pub fn delete_path(
    cfg: &DriveConfig,
    rel_path: &str,
    root_override: Option<&Path>,
) -> Result<DeleteResult, FileAccessError> {
    ensure_writable(cfg)?;
    let root = resolve_root(cfg, root_override)?;
    let target = resolve_jailed_path(&root, rel_path, true)?;
    if target == root {
        return Err(FileAccessError::new(
            400,
            "Refusing to delete the drive root.",
        ));
    }

    let deleted_name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let was_dir = target.is_dir();

    let res = if was_dir {
        fs::remove_dir_all(&target)
    } else {
        fs::remove_file(&target)
    };
    res.map_err(|e| {
        FileAccessError::new(500, format!("Failed to delete '{deleted_name}': {e}"))
    })?;

    Ok(DeleteResult {
        deleted: rel_path.to_string(),
        name: deleted_name,
        was_dir,
    })
}

pub fn resolve_upload_destination(
    cfg: &DriveConfig,
    parent_rel: &str,
    filename: &str,
    overwrite: bool,
    root_override: Option<&Path>,
) -> Result<(PathBuf, PathBuf), FileAccessError> {
    ensure_writable(cfg)?;
    let base_name = Path::new(filename)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| filename.to_string());
    let safe_name = validate_filename(&base_name)?;
    let root = resolve_root(cfg, root_override)?;
    let parent = resolve_jailed_path(&root, parent_rel, true)?;
    if !parent.is_dir() {
        return Err(FileAccessError::new(
            400,
            "Upload destination is not a directory.",
        ));
    }

    let parent_posix = to_relative_posix(&root, &parent);
    let make_rel = |n: &str| {
        if parent_posix.is_empty() {
            n.to_string()
        } else {
            format!("{parent_posix}/{n}")
        }
    };

    let mut target = resolve_jailed_path(&root, &make_rel(&safe_name), false)?;
    if target.exists() && !overwrite {
        let stem = target
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| safe_name.clone());
        let suffix = target
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let mut counter = 1u32;
        while target.exists() {
            let candidate_name = format!("{stem} ({counter}){suffix}");
            target = resolve_jailed_path(&root, &make_rel(&candidate_name), false)?;
            counter += 1;
        }
    }

    Ok((root, target))
}

/// Create a temporary ZIP archive of a folder (STORE compression for already-compressed media).
pub fn build_zip_tempfile(
    cfg: &DriveConfig,
    rel_path: &str,
    root_override: Option<&Path>,
) -> Result<(PathBuf, String, u64), FileAccessError> {
    let root = resolve_root(cfg, root_override)?;
    let target = resolve_jailed_path(&root, rel_path, true)?;
    if !target.is_dir() {
        return Err(FileAccessError::new(
            400,
            "ZIP download requires a directory path.",
        ));
    }

    let folder_name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.id.clone());
    let zip_name = format!("{folder_name}.zip");

    let named = tempfile::Builder::new()
        .prefix("uzidrive-zip-")
        .suffix(".zip")
        .tempfile()
        .map_err(|e| FileAccessError::new(500, format!("Failed to create temp zip: {e}")))?;

    let (file, tmp_path) = named
        .keep()
        .map_err(|e| FileAccessError::new(500, format!("Failed to persist temp zip: {e}")))?;

    let base_for_arc = if target != root {
        target.parent().unwrap_or(&root)
    } else {
        &root
    };

    let build_res: io::Result<()> = (|| {
        let mut zf = ZipWriter::new(file);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(true);

        let mut walk_builder = WalkDir::new(&target);
        if cfg.is_internal() {
            walk_builder = walk_builder.same_file_system(true);
        }
        for entry in walk_builder.into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let full = entry.path();
            let Ok(rel) = full.strip_prefix(base_for_arc) else {
                continue;
            };
            let arcname = rel.to_string_lossy().replace('\\', "/");
            if let Ok(mut src_file) = File::open(full)
                && zf.start_file(&arcname, options).is_ok()
            {
                let _ = io::copy(&mut src_file, &mut zf);
            }
        }
        zf.finish().map_err(io::Error::other)?;
        Ok(())
    })();

    if let Err(e) = build_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(FileAccessError::new(
            500,
            format!("Failed to build ZIP archive: {e}"),
        ));
    }

    let size = fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
    Ok((tmp_path, zip_name, size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn blocks_symlink_escaping_drive_root() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("drive");
        let outside = tmp.path().join("outside.txt");
        fs::create_dir(&root).unwrap();
        fs::write(&outside, "secret").unwrap();
        symlink(&outside, root.join("escape_link")).unwrap();

        let err = resolve_jailed_path(&root, "escape_link", true).unwrap_err();
        assert_eq!(err.status_code, 403);
    }

    #[test]
    fn deduplicates_uploaded_filenames() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("drive");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("movie.mp4"), "existing").unwrap();

        let cfg = DriveConfig::default();
        let (_, dest) = resolve_upload_destination(&cfg, "", "movie.mp4", false, Some(&root)).unwrap();
        assert_eq!(dest.file_name().unwrap(), "movie (1).mp4");

        let (_, dest_ov) = resolve_upload_destination(&cfg, "", "movie.mp4", true, Some(&root)).unwrap();
        assert_eq!(dest_ov.file_name().unwrap(), "movie.mp4");
    }
}

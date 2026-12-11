"""Secure path-jailed file explorer operations for UziDrive Web."""

from __future__ import annotations

import mimetypes
import os
import shutil
import stat
import tempfile
import zipfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Iterator, Optional

from .config import DriveConfig
from .controller import find_active_mountpoint

SYSTEM_HIDDEN_NAMES = {
    "$RECYCLE.BIN",
    "System Volume Information",
    "Autorun.inf",
    "autorun.inf",
    ".VolumeIcon.icns",
    ".VolumeIcon.ico",
    ".dropbox.device",
    "Thumbs.db",
    "desktop.ini",
}

IMAGE_EXTS = {".jpg", ".jpeg", ".png", ".gif", ".webp", ".svg", ".bmp", ".ico", ".avif"}
VIDEO_EXTS = {".mp4", ".webm", ".mkv", ".mov", ".avi", ".m4v", ".ogv"}
AUDIO_EXTS = {".mp3", ".flac", ".wav", ".ogg", ".m4a", ".aac", ".opus"}
TEXT_EXTS = {
    ".txt", ".md", ".json", ".yaml", ".yml", ".toml", ".ini", ".cfg", ".conf",
    ".log", ".csv", ".xml", ".html", ".css", ".js", ".ts", ".tsx", ".jsx",
    ".py", ".sh", ".bash", ".srt", ".vtt", ".nfo", ".sub",
}
PDF_EXTS = {".pdf"}
ARCHIVE_EXTS = {".zip", ".tar", ".gz", ".bz2", ".xz", ".7z", ".rar"}


class FileAccessError(Exception):
    """Structured filesystem error with an HTTP status code."""

    def __init__(self, status_code: int, detail: str):
        super().__init__(detail)
        self.status_code = status_code
        self.detail = detail


@dataclass
class FileEntry:
    name: str
    path: str
    is_dir: bool
    size: int
    mtime: float
    category: str
    mime_type: str
    extension: str
    is_hidden: bool

    def to_dict(self) -> dict:
        return asdict(self)


def classify_file(name: str, is_dir: bool) -> tuple[str, str, str]:
    if is_dir:
        return "folder", "inode/directory", ""
    ext = Path(name).suffix.lower()
    mime, _ = mimetypes.guess_type(name)
    mime = mime or "application/octet-stream"
    if ext in VIDEO_EXTS:
        return "video", mime, ext
    if ext in AUDIO_EXTS:
        return "audio", mime, ext
    if ext in IMAGE_EXTS:
        return "image", mime, ext
    if ext in PDF_EXTS:
        return "pdf", "application/pdf", ext
    if ext in TEXT_EXTS:
        return "text", mime if mime.startswith("text/") else "text/plain", ext
    if ext in ARCHIVE_EXTS:
        return "archive", mime, ext
    return "file", mime, ext


def is_hidden_name(name: str) -> bool:
    return name.startswith(".") or name in SYSTEM_HIDDEN_NAMES


def get_mounted_root(cfg: DriveConfig) -> Path:
    """Return the realpath of the drive's active mountpoint, or raise 409 if not mounted."""
    mnt = find_active_mountpoint(cfg)
    if not mnt or not os.path.isdir(mnt):
        raise FileAccessError(409, f"{cfg.name} is not mounted. Turn it ON first to browse files.")
    return Path(os.path.realpath(mnt))


def resolve_jailed_path(root: Path, rel_path: str = "", must_exist: bool = True) -> Path:
    """Resolve rel_path strictly inside root, blocking any symlink or '..' traversal."""
    root_real = Path(os.path.realpath(root))
    cleaned = (rel_path or "").strip().lstrip("/")
    if "\x00" in cleaned:
        raise FileAccessError(400, "Invalid path.")

    # Reject raw '..' segments explicitly before resolution
    parts = [p for p in Path(cleaned).parts if p not in ("", ".")]
    if any(p == ".." for p in parts):
        raise FileAccessError(403, "Access denied: path traversal is not allowed.")

    candidate = root_real.joinpath(*parts) if parts else root_real

    if must_exist:
        if not candidate.exists():
            raise FileAccessError(404, f"Path not found: /{cleaned}")
        resolved = Path(os.path.realpath(candidate))
    else:
        parent = candidate.parent
        if not parent.exists():
            raise FileAccessError(404, "Parent directory does not exist.")
        parent_real = Path(os.path.realpath(parent))
        resolved = parent_real / candidate.name

    root_str = str(root_real)
    res_str = str(resolved)
    if res_str != root_str and not res_str.startswith(root_str.rstrip("/") + "/"):
        raise FileAccessError(403, "Access denied: path escapes drive root.")
    return resolved


def to_relative_posix(root: Path, target: Path) -> str:
    try:
        rel = target.relative_to(root)
        val = rel.as_posix()
        return "" if val == "." else val
    except ValueError:
        return ""


def _build_entry(root: Path, full_path: Path, st: os.stat_result) -> FileEntry:
    is_dir = stat.S_ISDIR(st.st_mode)
    name = full_path.name
    category, mime_type, ext = classify_file(name, is_dir)
    return FileEntry(
        name=name,
        path=to_relative_posix(root, full_path),
        is_dir=is_dir,
        size=0 if is_dir else st.st_size,
        mtime=st.st_mtime,
        category=category,
        mime_type=mime_type,
        extension=ext,
        is_hidden=is_hidden_name(name),
    )


def list_directory(
    cfg: DriveConfig,
    rel_path: str = "",
    show_hidden: bool = False,
    sort_by: str = "name",
    sort_dir: str = "asc",
    root_override: Optional[Path] = None,
) -> dict:
    """List directory contents inside the mounted drive."""
    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    target = resolve_jailed_path(root, rel_path, must_exist=True)
    if not target.is_dir():
        raise FileAccessError(400, "Requested path is not a directory.")

    entries: list[FileEntry] = []
    try:
        with os.scandir(target) as it:
            for item in it:
                if not show_hidden and is_hidden_name(item.name):
                    continue
                try:
                    st = item.stat(follow_symlinks=False)
                except OSError:
                    continue
                entries.append(_build_entry(root, Path(item.path), st))
    except PermissionError as exc:
        raise FileAccessError(403, f"Permission denied: {exc}") from exc

    reverse = sort_dir.lower() == "desc"

    def _sort_key(e: FileEntry):
        if sort_by == "size":
            primary = e.size
        elif sort_by == "mtime":
            primary = e.mtime
        elif sort_by == "type":
            primary = (e.category, e.extension, e.name.lower())
        else:
            primary = e.name.lower()
        return primary

    folders = sorted([e for e in entries if e.is_dir], key=_sort_key, reverse=reverse)
    files = sorted([e for e in entries if not e.is_dir], key=_sort_key, reverse=reverse)
    ordered = folders + files

    rel_cur = to_relative_posix(root, target)
    parent_rel = to_relative_posix(root, target.parent) if target != root else None

    breadcrumbs = [{"name": cfg.name, "path": ""}]
    if rel_cur:
        acc = []
        for part in rel_cur.split("/"):
            acc.append(part)
            breadcrumbs.append({"name": part, "path": "/".join(acc)})

    return {
        "drive_id": cfg.id,
        "drive_name": cfg.name,
        "path": rel_cur,
        "parent": parent_rel,
        "breadcrumbs": breadcrumbs,
        "total": len(ordered),
        "folders_count": len(folders),
        "files_count": len(files),
        "entries": [e.to_dict() for e in ordered],
    }


def search_files(
    cfg: DriveConfig,
    query: str,
    rel_path: str = "",
    show_hidden: bool = False,
    limit: int = 150,
    root_override: Optional[Path] = None,
) -> dict:
    """Recursively search filenames within rel_path (case-insensitive substring match)."""
    q = (query or "").strip().lower()
    if not q:
        raise FileAccessError(400, "Search query cannot be empty.")

    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    start = resolve_jailed_path(root, rel_path, must_exist=True)
    if not start.is_dir():
        raise FileAccessError(400, "Search root must be a directory.")

    results: list[FileEntry] = []
    truncated = False

    for dirpath, dirnames, filenames in os.walk(start):
        if not show_hidden:
            dirnames[:] = [d for d in dirnames if not is_hidden_name(d)]
        else:
            dirnames[:] = list(dirnames)

        for name in dirnames + filenames:
            if not show_hidden and is_hidden_name(name):
                continue
            if q in name.lower():
                full = Path(dirpath) / name
                try:
                    st = full.stat()
                except OSError:
                    continue
                results.append(_build_entry(root, full, st))
                if len(results) >= limit:
                    truncated = True
                    break
        if truncated:
            break

    results.sort(key=lambda e: (not e.is_dir, e.name.lower()))
    return {
        "drive_id": cfg.id,
        "query": query,
        "base_path": to_relative_posix(root, start),
        "total": len(results),
        "truncated": truncated,
        "entries": [e.to_dict() for e in results],
    }


def validate_filename(name: str) -> str:
    cleaned = (name or "").strip()
    if not cleaned or cleaned in (".", "..") or "/" in cleaned or "\\" in cleaned or "\x00" in cleaned:
        raise FileAccessError(400, f"Invalid name: '{name}'")
    return cleaned


def create_folder(
    cfg: DriveConfig,
    parent_rel: str,
    name: str,
    root_override: Optional[Path] = None,
) -> FileEntry:
    folder_name = validate_filename(name)
    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    parent = resolve_jailed_path(root, parent_rel, must_exist=True)
    if not parent.is_dir():
        raise FileAccessError(400, "Parent path is not a directory.")

    new_dir = resolve_jailed_path(root, f"{to_relative_posix(root, parent)}/{folder_name}".lstrip("/"), must_exist=False)
    if new_dir.exists():
        raise FileAccessError(409, f"'{folder_name}' already exists.")
    try:
        new_dir.mkdir(parents=False, exist_ok=False)
    except OSError as exc:
        raise FileAccessError(500, f"Failed to create folder: {exc}") from exc
    return _build_entry(root, new_dir, new_dir.stat())


def rename_or_move(
    cfg: DriveConfig,
    rel_path: str,
    new_name: Optional[str] = None,
    dest_dir_rel: Optional[str] = None,
    root_override: Optional[Path] = None,
) -> FileEntry:
    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    src = resolve_jailed_path(root, rel_path, must_exist=True)
    if src == root:
        raise FileAccessError(400, "Cannot rename or move the drive root.")

    target_dir = resolve_jailed_path(root, dest_dir_rel, must_exist=True) if dest_dir_rel is not None else src.parent
    if not target_dir.is_dir():
        raise FileAccessError(400, "Destination must be a directory.")

    final_name = validate_filename(new_name) if new_name is not None else src.name
    dest_rel = f"{to_relative_posix(root, target_dir)}/{final_name}".lstrip("/")
    dest = resolve_jailed_path(root, dest_rel, must_exist=False)

    if dest == src:
        return _build_entry(root, src, src.stat())
    if dest.exists():
        raise FileAccessError(409, f"Destination '{final_name}' already exists.")
    if src.is_dir() and (str(dest).startswith(str(src).rstrip("/") + "/")):
        raise FileAccessError(400, "Cannot move a folder inside itself.")

    try:
        shutil.move(str(src), str(dest))
    except OSError as exc:
        raise FileAccessError(500, f"Failed to rename/move: {exc}") from exc
    return _build_entry(root, dest, dest.stat())


def delete_path(
    cfg: DriveConfig,
    rel_path: str,
    root_override: Optional[Path] = None,
) -> dict:
    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    target = resolve_jailed_path(root, rel_path, must_exist=True)
    if target == root:
        raise FileAccessError(400, "Refusing to delete the drive root.")

    deleted_name = target.name
    was_dir = target.is_dir()
    try:
        if was_dir:
            shutil.rmtree(target)
        else:
            target.unlink()
    except OSError as exc:
        raise FileAccessError(500, f"Failed to delete '{deleted_name}': {exc}") from exc
    return {"deleted": rel_path, "name": deleted_name, "was_dir": was_dir}


def resolve_upload_destination(
    cfg: DriveConfig,
    parent_rel: str,
    filename: str,
    overwrite: bool = False,
    root_override: Optional[Path] = None,
) -> tuple[Path, Path]:
    """Validate and return (root, target_path) for an incoming upload."""
    safe_name = validate_filename(os.path.basename(filename))
    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    parent = resolve_jailed_path(root, parent_rel, must_exist=True)
    if not parent.is_dir():
        raise FileAccessError(400, "Upload destination is not a directory.")

    rel_target = f"{to_relative_posix(root, parent)}/{safe_name}".lstrip("/")
    target = resolve_jailed_path(root, rel_target, must_exist=False)
    if target.exists() and not overwrite:
        # Auto-deduplicate filename like "file (1).ext" to avoid accidental data loss
        stem = target.stem
        suffix = target.suffix
        counter = 1
        while target.exists():
            candidate_name = f"{stem} ({counter}){suffix}"
            target = resolve_jailed_path(
                root,
                f"{to_relative_posix(root, parent)}/{candidate_name}".lstrip("/"),
                must_exist=False,
            )
            counter += 1
    return root, target


def build_zip_tempfile(
    cfg: DriveConfig,
    rel_path: str,
    root_override: Optional[Path] = None,
) -> tuple[Path, str]:
    """Create a temporary ZIP archive of a folder (STORE compression for already-compressed media)."""
    root = Path(os.path.realpath(root_override)) if root_override else get_mounted_root(cfg)
    target = resolve_jailed_path(root, rel_path, must_exist=True)
    if not target.is_dir():
        raise FileAccessError(400, "ZIP download requires a directory path.")

    zip_name = f"{target.name or cfg.id}.zip"
    tmp_fd, tmp_path_str = tempfile.mkstemp(prefix="uzidrive-zip-", suffix=".zip")
    os.close(tmp_fd)
    tmp_path = Path(tmp_path_str)

    try:
        with zipfile.ZipFile(tmp_path, "w", compression=zipfile.ZIP_STORED, allowZip64=True) as zf:
            for dirpath, _dirnames, filenames in os.walk(target):
                for fname in filenames:
                    full = Path(dirpath) / fname
                    arcname = full.relative_to(target.parent if target != root else root).as_posix()
                    try:
                        zf.write(full, arcname=arcname)
                    except OSError:
                        continue
    except Exception:
        tmp_path.unlink(missing_ok=True)
        raise

    return tmp_path, zip_name


def stream_file_and_cleanup(path: Path, chunk_size: int = 1024 * 1024) -> Iterator[bytes]:
    """Stream a temporary file in chunks and delete it once finished."""
    try:
        with path.open("rb") as fh:
            while True:
                chunk = fh.read(chunk_size)
                if not chunk:
                    break
                yield chunk
    finally:
        path.unlink(missing_ok=True)

"""Configuration management for UziDrive (supports multiple independent drives)."""

from __future__ import annotations

import json
import os
import re
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Optional

CONFIG_DIR = Path(os.path.expanduser("~/.config/uzidrive"))
CONFIG_PATH = CONFIG_DIR / "config.json"

DEFAULT_DRIVE_CONFIG = {
    "id": "external",
    "name": "External HDD",
    "disk_by_id": "/dev/disk/by-id/usb-YOUR_DRIVE_ID-0:0",
    "crypto_part_suffix": "-part2",
    "crypto_uuid": "00000000-0000-0000-0000-000000000000",
    "mapper_name": "YOUR_MAPPER_NAME",
    "mountpoint": "/mnt/External",
    "usb3_port": "2-0:1.0/usb2-port1",
    "usb2_port": "1-0:1.0/usb1-port3",
    "root_hub_bus": "002",
    "port_helper": "/usr/local/sbin/uzidrive-usb-port",
    "wake_timeout_sec": 20,
    "mount_timeout_sec": 12,
    "busy_wait_timeout_sec": 300,
    "busy_poll_interval_sec": 1.5,
    "notifications": True,
}


def slugify_drive_id(name: str) -> str:
    """Derive a clean lowercase identifier from a drive name."""
    slug = re.sub(r"[^a-z0-9]+", "-", name.strip().lower()).strip("-")
    return slug or "drive"


@dataclass
class DriveConfig:
    id: str = DEFAULT_DRIVE_CONFIG["id"]
    name: str = DEFAULT_DRIVE_CONFIG["name"]
    disk_by_id: str = DEFAULT_DRIVE_CONFIG["disk_by_id"]
    crypto_part_suffix: str = DEFAULT_DRIVE_CONFIG["crypto_part_suffix"]
    crypto_uuid: str = DEFAULT_DRIVE_CONFIG["crypto_uuid"]
    mapper_name: str = DEFAULT_DRIVE_CONFIG["mapper_name"]
    mountpoint: str = DEFAULT_DRIVE_CONFIG["mountpoint"]
    usb3_port: str = DEFAULT_DRIVE_CONFIG["usb3_port"]
    usb2_port: str = DEFAULT_DRIVE_CONFIG["usb2_port"]
    root_hub_bus: str = DEFAULT_DRIVE_CONFIG["root_hub_bus"]
    port_helper: str = DEFAULT_DRIVE_CONFIG["port_helper"]
    wake_timeout_sec: int = DEFAULT_DRIVE_CONFIG["wake_timeout_sec"]
    mount_timeout_sec: int = DEFAULT_DRIVE_CONFIG["mount_timeout_sec"]
    busy_wait_timeout_sec: int = DEFAULT_DRIVE_CONFIG["busy_wait_timeout_sec"]
    busy_poll_interval_sec: float = DEFAULT_DRIVE_CONFIG["busy_poll_interval_sec"]
    notifications: bool = DEFAULT_DRIVE_CONFIG["notifications"]

    @property
    def crypto_part_by_id(self) -> str:
        return f"{self.disk_by_id}{self.crypto_part_suffix}"

    @property
    def mapper_path(self) -> str:
        return f"/dev/mapper/{self.mapper_name}"

    @property
    def usb3_disable_path(self) -> Path:
        return Path("/sys/bus/usb/devices") / self.usb3_port / "disable"

    @property
    def usb2_disable_path(self) -> Path:
        return Path("/sys/bus/usb/devices") / self.usb2_port / "disable"


@dataclass
class AppConfig:
    version: int = 2
    notifications: bool = True
    web_host: str = "0.0.0.0"
    web_port: int = 8001
    drives: list[DriveConfig] = field(default_factory=lambda: [DriveConfig()])


def _parse_drive(raw: dict, fallback_notifications: bool = True) -> DriveConfig:
    merged = dict(DEFAULT_DRIVE_CONFIG)
    merged["notifications"] = fallback_notifications
    for key in merged:
        if key in raw:
            merged[key] = raw[key]
    if not raw.get("id"):
        merged["id"] = slugify_drive_id(str(merged["name"]))
    return DriveConfig(**merged)


def load_app_config(path: Path = CONFIG_PATH) -> AppConfig:
    """Load multi-drive configuration from disk, migrating v1 configs transparently."""
    if not path.exists():
        app_cfg = AppConfig()
        save_app_config(app_cfg, path)
        return app_cfg

    try:
        with path.open("r", encoding="utf-8") as fh:
            raw = json.load(fh)
    except (OSError, json.JSONDecodeError):
        return AppConfig()

    # v2 multi-drive schema
    if isinstance(raw, dict) and isinstance(raw.get("drives"), list) and raw["drives"]:
        global_notif = bool(raw.get("notifications", True))
        web_host = str(raw.get("web_host", "0.0.0.0"))
        web_port = int(raw.get("web_port", 8001))
        drives = [_parse_drive(item, fallback_notifications=global_notif) for item in raw["drives"] if isinstance(item, dict)]
        if not drives:
            drives = [DriveConfig(notifications=global_notif)]
        return AppConfig(
            version=int(raw.get("version", 2)),
            notifications=global_notif,
            web_host=web_host,
            web_port=web_port,
            drives=drives,
        )

    # Legacy v1 single-drive schema -> wrap seamlessly in AppConfig
    if isinstance(raw, dict):
        drive = _parse_drive(raw)
        return AppConfig(version=2, notifications=drive.notifications, drives=[drive])

    return AppConfig()


def save_app_config(app_cfg: AppConfig, path: Path = CONFIG_PATH) -> None:
    """Persist multi-drive configuration to disk in v2 format."""
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "version": 2,
        "notifications": app_cfg.notifications,
        "web_host": app_cfg.web_host,
        "web_port": app_cfg.web_port,
        "drives": [asdict(d) for d in app_cfg.drives],
    }
    with path.open("w", encoding="utf-8") as fh:
        json.dump(payload, fh, indent=2)
        fh.write("\n")


def resolve_drive(app_cfg: AppConfig, selector: Optional[str] = None) -> DriveConfig:
    """Resolve a single DriveConfig by id, exact name, or unique case-insensitive substring."""
    if not app_cfg.drives:
        raise ValueError("No drives configured in UziDrive config.")

    if not selector:
        if len(app_cfg.drives) == 1:
            return app_cfg.drives[0]
        available = ", ".join(f"{d.id} ({d.name})" for d in app_cfg.drives)
        raise ValueError(f"Multiple drives configured; specify one of: {available}, or pass --all.")

    needle = selector.strip().lower()
    # 1. Exact ID match
    for d in app_cfg.drives:
        if d.id.lower() == needle:
            return d
    # 2. Exact name match
    for d in app_cfg.drives:
        if d.name.lower() == needle:
            return d
    # 3. Unique substring match on ID or name
    matches = [d for d in app_cfg.drives if needle in d.id.lower() or needle in d.name.lower()]
    if len(matches) == 1:
        return matches[0]
    if len(matches) > 1:
        names = ", ".join(f"{d.id} ({d.name})" for d in matches)
        raise ValueError(f"Ambiguous drive '{selector}' — matches: {names}")

    available = ", ".join(f"{d.id} ({d.name})" for d in app_cfg.drives)
    raise ValueError(f"Unknown drive '{selector}'. Configured drives: {available}")


# Backward-compatible helpers (v1 API)
def load_config(path: Path = CONFIG_PATH) -> DriveConfig:
    """Load the primary (first) configured drive."""
    return load_app_config(path).drives[0]


def save_config(cfg: DriveConfig, path: Path = CONFIG_PATH) -> None:
    """Save a single-drive configuration (updates matching drive or writes single-drive v2)."""
    if path.exists():
        app_cfg = load_app_config(path)
        updated = False
        for i, existing in enumerate(app_cfg.drives):
            if existing.id == cfg.id or existing.crypto_uuid == cfg.crypto_uuid:
                app_cfg.drives[i] = cfg
                updated = True
                break
        if not updated:
            app_cfg.drives.append(cfg)
        save_app_config(app_cfg, path)
    else:
        save_app_config(AppConfig(notifications=cfg.notifications, drives=[cfg]), path)


def runtime_dir() -> Path:
    """Return per-user runtime directory for transient state & cancel flags."""
    base = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    path = Path(base) / "uzidrive"
    path.mkdir(parents=True, exist_ok=True)
    return path

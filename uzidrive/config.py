"""Configuration management for UziDrive."""

from __future__ import annotations

import json
import os
from dataclasses import asdict, dataclass
from pathlib import Path

CONFIG_DIR = Path(os.path.expanduser("~/.config/uzidrive"))
CONFIG_PATH = CONFIG_DIR / "config.json"

DEFAULT_DRIVE_CONFIG = {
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


@dataclass
class DriveConfig:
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


def load_config(path: Path = CONFIG_PATH) -> DriveConfig:
    """Load configuration from disk, creating defaults on first run."""
    if not path.exists():
        cfg = DriveConfig()
        save_config(cfg, path)
        return cfg

    try:
        with path.open("r", encoding="utf-8") as fh:
            raw = json.load(fh)
    except (OSError, json.JSONDecodeError):
        return DriveConfig()

    merged = dict(DEFAULT_DRIVE_CONFIG)
    for key in merged:
        if key in raw:
            merged[key] = raw[key]
    return DriveConfig(**merged)


def save_config(cfg: DriveConfig, path: Path = CONFIG_PATH) -> None:
    """Persist configuration to disk."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as fh:
        json.dump(asdict(cfg), fh, indent=2)
        fh.write("\n")


def runtime_dir() -> Path:
    """Return per-user runtime directory for transient state & cancel flags."""
    base = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    path = Path(base) / "uzidrive"
    path.mkdir(parents=True, exist_ok=True)
    return path

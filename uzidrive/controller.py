"""Core drive power, BitLocker, mount, and busy-process controller for UziDrive."""

from __future__ import annotations

import json
import logging
import os
import shutil
import subprocess
import time
from dataclasses import asdict, dataclass, field
from enum import Enum
from pathlib import Path
from typing import Callable, Optional

from .config import DriveConfig, runtime_dir
from .keyring import get_passphrase, has_passphrase, prompt_passphrase_gui, store_passphrase

logger = logging.getLogger(__name__)

FRIENDLY_APP_NAMES = {
    "nautilus": "Files (nautilus)",
    "vlc": "VLC",
    "mpv": "mpv",
    "celluloid": "Celluloid",
    "totem": "Videos",
    "qbittorrent": "qBittorrent",
    "qbittorrent-nox": "qBittorrent",
    "Plex Media Serv": "Plex Media Server",
    "Plex Transcoder": "Plex Transcoder",
    "ffmpeg": "FFmpeg",
    "bash": "Terminal (bash)",
    "zsh": "Terminal (zsh)",
    "fish": "Terminal (fish)",
    "python3": "Python",
    "rsync": "rsync",
    "cp": "File Copy (cp)",
    "mv": "File Move (mv)",
}


class DriveState(str, Enum):
    OFF = "off"
    DISCONNECTED = "disconnected"
    LOCKED = "locked"
    UNLOCKED = "unlocked"
    MOUNTED = "mounted"
    STALE = "stale"


@dataclass
class BusyProcess:
    pid: int
    comm: str
    label: str


@dataclass
class DriveStatus:
    state: DriveState
    name: str
    mountpoint: str
    drive_id: str = "external"
    disk_device: Optional[str] = None
    crypto_device: Optional[str] = None
    mapper_path: Optional[str] = None
    port_disabled: bool = False
    keyring_saved: bool = False
    total_gb: Optional[float] = None
    used_gb: Optional[float] = None
    free_gb: Optional[float] = None
    busy_processes: list[BusyProcess] = field(default_factory=list)
    operation: Optional[dict] = None

    def to_dict(self) -> dict:
        data = asdict(self)
        data["state"] = self.state.value
        return data


@dataclass
class ActionResult:
    ok: bool
    code: str
    message: str
    drive_id: str = ""
    status: Optional[DriveStatus] = None
    blockers: list[BusyProcess] = field(default_factory=list)

    def to_dict(self) -> dict:
        return {
            "ok": self.ok,
            "code": self.code,
            "drive_id": self.drive_id,
            "message": self.message,
            "blockers": [asdict(b) for b in self.blockers],
            "status": self.status.to_dict() if self.status else None,
        }


def _safe_id(drive_id: Optional[str]) -> str:
    cleaned = "".join(ch for ch in (drive_id or "default") if ch.isalnum() or ch in ("-", "_"))
    return cleaned or "default"


def _op_state_path(drive_id: Optional[str] = None) -> Path:
    if drive_id:
        return runtime_dir() / f"op-{_safe_id(drive_id)}.json"
    return runtime_dir() / "operation.json"


def _cancel_flag_path(drive_id: Optional[str] = None) -> Path:
    if drive_id:
        return runtime_dir() / f"cancel-{_safe_id(drive_id)}"
    return runtime_dir() / "cancel"


def set_operation_state(
    action: Optional[str],
    message: str = "",
    blockers: Optional[list[BusyProcess]] = None,
    drive_id: Optional[str] = None,
) -> None:
    """Publish current transient operation state for a drive so tray & CLI stay in sync."""
    path = _op_state_path(drive_id)
    if action is None:
        try:
            path.unlink()
        except FileNotFoundError:
            pass
        return

    payload = {
        "drive_id": drive_id or "default",
        "action": action,
        "message": message,
        "blockers": [asdict(b) for b in (blockers or [])],
        "pid": os.getpid(),
        "updated_at": time.time(),
    }
    tmp = path.with_suffix(".tmp")
    with tmp.open("w", encoding="utf-8") as fh:
        json.dump(payload, fh)
    tmp.replace(path)


def get_operation_state(drive_id: Optional[str] = None) -> Optional[dict]:
    """Read active transient operation state for a drive, clearing stale entries."""
    path = _op_state_path(drive_id)
    if not path.exists():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        pid = data.get("pid")
        if isinstance(pid, int) and pid > 0:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                path.unlink(missing_ok=True)
                return None
            except PermissionError:
                pass
        return data
    except (OSError, json.JSONDecodeError):
        return None


def request_cancel(drive_id: Optional[str] = None) -> None:
    """Signal a waiting power-off operation (for one drive or all) to cancel cleanly."""
    _cancel_flag_path(drive_id).write_text(str(time.time()), encoding="utf-8")


def clear_cancel(drive_id: Optional[str] = None) -> None:
    _cancel_flag_path(drive_id).unlink(missing_ok=True)


def is_cancel_requested(drive_id: Optional[str] = None) -> bool:
    if drive_id and _cancel_flag_path(drive_id).exists():
        return True
    return _cancel_flag_path(None).exists()


def send_notification(
    cfg: DriveConfig,
    title: str,
    body: str,
    urgency: str = "normal",
    icon: str = "drive-harddisk-usb",
) -> None:
    """Send a desktop notification when notifications are enabled and a session bus exists."""
    if not cfg.notifications:
        return
    if not shutil.which("notify-send"):
        return
    env = dict(os.environ)
    if not env.get("DBUS_SESSION_BUS_ADDRESS"):
        bus = f"/run/user/{os.getuid()}/bus"
        if os.path.exists(bus):
            env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
        else:
            return
    try:
        subprocess.run(
            [
                "notify-send",
                "-a",
                "UziDrive",
                "-u",
                urgency,
                "-i",
                icon,
                title,
                body,
            ],
            env=env,
            timeout=3,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.SubprocessError):
        pass


def is_mounted(mountpoint: str) -> bool:
    """Check /proc/mounts without touching the disk itself."""
    if not mountpoint:
        return False
    target = os.path.realpath(mountpoint) if os.path.exists(mountpoint) else mountpoint
    try:
        with open("/proc/mounts", "r", encoding="utf-8") as fh:
            for line in fh:
                parts = line.split()
                if len(parts) >= 2:
                    mnt = parts[1].replace("\\040", " ")
                    if mnt == target or mnt == mountpoint:
                        return True
    except OSError:
        pass
    return False


def find_active_mountpoint(cfg: DriveConfig) -> Optional[str]:
    """Return the active mountpoint from /proc/mounts (checking both configured path and mapper device)."""
    candidates: set[str] = set()
    if cfg.mapper_path and os.path.exists(cfg.mapper_path):
        candidates.add(cfg.mapper_path)
        candidates.add(os.path.realpath(cfg.mapper_path))
    target = os.path.realpath(cfg.mountpoint) if cfg.mountpoint and os.path.exists(cfg.mountpoint) else cfg.mountpoint

    try:
        with open("/proc/mounts", "r", encoding="utf-8") as fh:
            for line in fh:
                parts = line.split()
                if len(parts) < 2:
                    continue
                src = parts[0].replace("\\040", " ")
                mnt = parts[1].replace("\\040", " ")
                if target and (mnt == target or mnt == cfg.mountpoint):
                    return mnt
                if candidates:
                    if src in candidates:
                        return mnt
                    if src.startswith("/dev/") and os.path.exists(src) and os.path.realpath(src) in candidates:
                        return mnt
    except OSError:
        pass
    return None


def is_port_disabled(cfg: DriveConfig) -> bool:
    """Return True if the configured USB 3.0 port disable sysfs flag is 1."""
    try:
        val = cfg.usb3_disable_path.read_text(encoding="utf-8").strip()
        return val == "1"
    except OSError:
        return False


def resolve_disk_device(cfg: DriveConfig) -> Optional[str]:
    """Resolve the current /dev/sdX path of the configured external HDD."""
    if os.path.exists(cfg.disk_by_id):
        return os.path.realpath(cfg.disk_by_id)
    return None


def resolve_crypto_device(cfg: DriveConfig) -> Optional[str]:
    """Resolve the current /dev/sdXN BitLocker partition path."""
    if os.path.exists(cfg.crypto_part_by_id):
        return os.path.realpath(cfg.crypto_part_by_id)
    by_uuid = f"/dev/disk/by-uuid/{cfg.crypto_uuid}"
    if os.path.exists(by_uuid):
        return os.path.realpath(by_uuid)
    return None


def find_busy_processes(mountpoint: str) -> list[BusyProcess]:
    """Identify user processes currently holding files or working directories on mountpoint."""
    if not mountpoint:
        return []
    target = os.path.realpath(mountpoint) if os.path.exists(mountpoint) else mountpoint
    prefix = target.rstrip("/") + "/"
    found: dict[int, BusyProcess] = {}
    my_pid = os.getpid()

    def _add_pid(pid: int) -> None:
        if pid == my_pid or pid in found:
            return
        try:
            comm = Path(f"/proc/{pid}/comm").read_text(encoding="utf-8").strip()
        except OSError:
            return
        label = FRIENDLY_APP_NAMES.get(comm, comm)
        found[pid] = BusyProcess(pid=pid, comm=comm, label=label)

    try:
        for entry in os.scandir("/proc"):
            if not entry.name.isdigit():
                continue
            pid = int(entry.name)
            if pid == my_pid:
                continue
            try:
                cwd = os.readlink(f"/proc/{pid}/cwd")
                if cwd == target or cwd.startswith(prefix):
                    _add_pid(pid)
                    continue
            except OSError:
                pass
            fd_dir = f"/proc/{pid}/fd"
            try:
                for fd in os.scandir(fd_dir):
                    try:
                        link = os.readlink(fd.path)
                        if link == target or link.startswith(prefix):
                            _add_pid(pid)
                            break
                    except OSError:
                        continue
            except OSError:
                continue
    except OSError:
        pass

    if shutil.which("fuser"):
        try:
            res = subprocess.run(
                ["fuser", "-m", target],
                capture_output=True,
                text=True,
                timeout=3,
            )
            for token in (res.stdout + " " + res.stderr).split():
                digits = "".join(ch for ch in token if ch.isdigit())
                if digits:
                    _add_pid(int(digits))
        except (OSError, subprocess.SubprocessError):
            pass

    return sorted(found.values(), key=lambda p: (p.label.lower(), p.pid))


def is_mapper_stale(cfg: DriveConfig, crypto_dev: Optional[str]) -> bool:
    """Return True if the dm-crypt mapper exists but its backing partition is gone or mismatched."""
    if not os.path.exists(cfg.mapper_path):
        return False
    dm_real = os.path.realpath(cfg.mapper_path)
    dm_name = os.path.basename(dm_real)
    slaves_dir = Path(f"/sys/block/{dm_name}/slaves")
    if not slaves_dir.is_dir():
        return False
    slaves = list(slaves_dir.iterdir())
    if not slaves:
        return True
    expected = os.path.basename(crypto_dev) if crypto_dev else None
    for slave in slaves:
        if not slave.exists():
            return True
        if expected and slave.name != expected:
            return True
    return False


def get_status(cfg: DriveConfig, include_keyring: bool = False) -> DriveStatus:
    """Inspect current drive state with ZERO disk spin-up I/O."""
    port_disabled = is_port_disabled(cfg)
    disk_dev = resolve_disk_device(cfg)
    crypto_dev = resolve_crypto_device(cfg)
    mapper_exists = os.path.exists(cfg.mapper_path)
    active_mnt = find_active_mountpoint(cfg)
    mounted = active_mnt is not None or is_mounted(cfg.mountpoint)
    effective_mnt = active_mnt or cfg.mountpoint
    stale_mapper = is_mapper_stale(cfg, crypto_dev) if mapper_exists else False

    if stale_mapper:
        state = DriveState.STALE
    elif disk_dev is None:
        if mounted or mapper_exists:
            state = DriveState.STALE
        elif port_disabled:
            state = DriveState.OFF
        else:
            state = DriveState.DISCONNECTED
    else:
        if mounted:
            state = DriveState.MOUNTED
        elif mapper_exists:
            state = DriveState.UNLOCKED
        else:
            state = DriveState.LOCKED

    total_gb = used_gb = free_gb = None
    busy: list[BusyProcess] = []
    if state == DriveState.MOUNTED and effective_mnt:
        try:
            st = os.statvfs(effective_mnt)
            total_gb = round((st.f_blocks * st.f_frsize) / (1024**3), 1)
            free_gb = round((st.f_bavail * st.f_frsize) / (1024**3), 1)
            used_gb = round(total_gb - free_gb, 1)
        except OSError:
            pass
        busy = find_busy_processes(effective_mnt)

    return DriveStatus(
        state=state,
        drive_id=cfg.id,
        name=cfg.name,
        mountpoint=effective_mnt,
        disk_device=disk_dev,
        crypto_device=crypto_dev,
        mapper_path=cfg.mapper_path if mapper_exists else None,
        port_disabled=port_disabled,
        keyring_saved=has_passphrase(cfg.crypto_uuid) if include_keyring else False,
        total_gb=total_gb,
        used_gb=used_gb,
        free_gb=free_gb,
        busy_processes=busy,
        operation=get_operation_state(cfg.id),
    )


def _run_port_helper(cfg: DriveConfig, args: list[str]) -> tuple[bool, str]:
    """Invoke the locked-down root helper via passwordless sudo."""
    helper = cfg.port_helper
    if not os.path.exists(helper):
        return (
            False,
            f"Root port helper not installed at {helper}. Run scripts/install.sh once first.",
        )

    cmd = ["sudo", "-n", helper, *args]
    res = subprocess.run(cmd, capture_output=True, text=True, timeout=15)
    if res.returncode != 0:
        err = (res.stderr or res.stdout).strip()
        if "password is required" in err.lower():
            return (
                False,
                "Passwordless sudo rule for uzidrive-usb-port is not installed. Run scripts/install.sh once.",
            )
        return False, err or f"Helper exited with code {res.returncode}"
    return True, res.stdout.strip()


def _wake_usb_root_hub(cfg: DriveConfig) -> None:
    """Poke the USB root hub via lsusb so an autosuspended hub immediately polls re-enabled ports."""
    if not shutil.which("lsusb"):
        return
    for cmd in (["lsusb", "-s", f"{cfg.root_hub_bus}:001"], ["lsusb"]):
        try:
            subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
        except (OSError, subprocess.SubprocessError):
            pass


def _unlock_via_udisks_dbus(crypto_dev: str, passphrase: str) -> tuple[bool, str]:
    """Unlock BitLocker partition via UDisks2 D-Bus (never puts passphrase on argv or disk)."""
    dev_name = os.path.basename(crypto_dev)
    obj_path = f"/org/freedesktop/UDisks2/block_devices/{dev_name}"
    try:
        import dbus

        bus = dbus.SystemBus()
        obj = bus.get_object("org.freedesktop.UDisks2", obj_path)
        iface = dbus.Interface(obj, "org.freedesktop.UDisks2.Encrypted")
        cleartext = iface.Unlock(passphrase, dbus.Dictionary({}, signature="sv"))
        return True, str(cleartext)
    except Exception as exc:
        msg = str(exc)
        if "AlreadyUnlocked" in msg or "already unlocked" in msg.lower():
            return True, "already unlocked"
        return False, msg


def _unmount_drive(cfg: DriveConfig) -> tuple[bool, str]:
    """Unmount the drive cleanly without triggering interactive Polkit fstab prompts."""
    active_mnt = find_active_mountpoint(cfg) or (cfg.mountpoint if is_mounted(cfg.mountpoint) else None)
    if not active_mnt:
        return True, "already unmounted"

    os.sync()

    # For fstab mounts under /mnt/*, prefer the passwordless root helper first so
    # GNOME Polkit does not pop up an authentication dialog for fstab entries.
    if active_mnt.startswith("/mnt/") and os.path.exists(cfg.port_helper):
        ok, msg = _run_port_helper(cfg, ["umount", active_mnt])
        if ok and not is_mounted(active_mnt):
            return True, "unmounted via helper"

    # For udisks2 mounts (e.g. /run/media/<user>/<label>) or fallback: udisksctl works
    # cleanly without root and without any Polkit prompt.
    if os.path.exists(cfg.mapper_path) and shutil.which("udisksctl"):
        res = subprocess.run(
            ["udisksctl", "unmount", "--no-user-interaction", "-b", cfg.mapper_path],
            capture_output=True,
            text=True,
            timeout=20,
        )
        if res.returncode == 0 or not is_mounted(active_mnt):
            return True, "unmounted via udisksctl"

    # Fallback: plain umount
    res = subprocess.run(
        ["umount", active_mnt],
        capture_output=True,
        text=True,
        timeout=20,
    )
    if res.returncode == 0 or not is_mounted(active_mnt):
        return True, "unmounted via umount"
    return False, res.stderr.strip() or "Failed to unmount"


def _lock_drive(cfg: DriveConfig, crypto_dev: Optional[str]) -> tuple[bool, str]:
    """Lock the BitLocker dm-crypt mapping cleanly."""
    if not os.path.exists(cfg.mapper_path):
        return True, "already locked"

    if crypto_dev and shutil.which("udisksctl"):
        res = subprocess.run(
            ["udisksctl", "lock", "--no-user-interaction", "-b", crypto_dev],
            capture_output=True,
            text=True,
            timeout=20,
        )
        if res.returncode == 0 or not os.path.exists(cfg.mapper_path):
            return True, "locked via udisksctl"
        return False, (res.stderr or res.stdout).strip()

    return False, "Cannot lock BitLocker device (udisksctl unavailable or partition missing)"


def power_on(
    cfg: DriveConfig,
    auto_unlock: bool = True,
    prompt_gui: bool = False,
    on_status: Optional[Callable[[str], None]] = None,
) -> ActionResult:
    """Enable USB port, wake root hub, auto-unlock BitLocker via GNOME Keyring, and mount."""
    clear_cancel(cfg.id)
    status = get_status(cfg)

    def _emit(msg: str) -> None:
        logger.info("[%s] %s", cfg.id, msg)
        if on_status:
            on_status(msg)

    if status.state == DriveState.MOUNTED:
        return ActionResult(
            ok=True,
            code="already_on",
            drive_id=cfg.id,
            message=f"{cfg.name} is already ON and mounted at {status.mountpoint}.",
            status=status,
        )

    try:
        set_operation_state("waking", f"Waking {cfg.name}...", drive_id=cfg.id)

        if status.state == DriveState.STALE:
            _emit("Cleaning up stale mount/mapper from previous disconnect...")
            if cfg.mountpoint.startswith("/mnt/"):
                _run_port_helper(cfg, ["cleanup-stale", cfg.mountpoint, cfg.mapper_name])

        # 1. Re-enable USB ports if disabled or drive not present
        if status.port_disabled or status.disk_device is None:
            _emit("Re-enabling USB ports...")
            ok, msg = _run_port_helper(cfg, ["on", cfg.usb3_port, cfg.usb2_port])
            if not ok:
                send_notification(cfg, f"UziDrive — {cfg.name} Error", msg, urgency="critical")
                return ActionResult(ok=False, code="helper_error", drive_id=cfg.id, message=msg, status=get_status(cfg))

            _emit("Waking USB root hub...")
            _wake_usb_root_hub(cfg)

            deadline = time.time() + cfg.wake_timeout_sec
            last_poke = time.time()
            while time.time() < deadline:
                if resolve_crypto_device(cfg):
                    break
                if time.time() - last_poke >= 2.5:
                    _wake_usb_root_hub(cfg)
                    last_poke = time.time()
                time.sleep(0.5)

        crypto_dev = resolve_crypto_device(cfg)
        if not crypto_dev:
            msg = (
                f"{cfg.name} did not appear within {cfg.wake_timeout_sec}s. "
                "Check that the USB cable is plugged in."
            )
            send_notification(cfg, f"{cfg.name} not found", msg, urgency="critical")
            return ActionResult(ok=False, code="wake_timeout", drive_id=cfg.id, message=msg, status=get_status(cfg))

        # 2. Unlock BitLocker via GNOME Keyring
        if auto_unlock and not os.path.exists(cfg.mapper_path):
            set_operation_state("unlocking", f"Unlocking {cfg.name}...", drive_id=cfg.id)
            passphrase = get_passphrase(cfg.crypto_uuid)

            if not passphrase and prompt_gui:
                passphrase = prompt_passphrase_gui(cfg.name)
                if passphrase:
                    try:
                        store_passphrase(cfg.crypto_uuid, cfg.name, passphrase)
                    except RuntimeError as exc:
                        logger.warning("Could not save passphrase to keyring: %s", exc)

            if not passphrase:
                msg = (
                    f"{cfg.name} is awake ({crypto_dev}), but no BitLocker password was found in GNOME Keyring. "
                    f"Save it once with 'uzidrive set-password {cfg.id}' or via the tray menu."
                )
                send_notification(cfg, f"{cfg.name} awake (Locked)", msg, urgency="normal")
                return ActionResult(ok=False, code="no_passphrase", drive_id=cfg.id, message=msg, status=get_status(cfg))

            _emit("Unlocking BitLocker volume via GNOME Keyring...")
            ok, unlock_msg = _unlock_via_udisks_dbus(crypto_dev, passphrase)
            if not ok:
                msg = f"Failed to unlock {cfg.name}: {unlock_msg}"
                send_notification(cfg, f"{cfg.name} unlock failed", msg, urgency="critical")
                return ActionResult(ok=False, code="unlock_failed", drive_id=cfg.id, message=msg, status=get_status(cfg))

        # 3. Mount filesystem (supports both systemd /etc/fstab /mnt/* and udisks2 /run/media/*)
        if os.path.exists(cfg.mapper_path) and not find_active_mountpoint(cfg):
            set_operation_state("mounting", f"Mounting {cfg.name}...", drive_id=cfg.id)
            is_fstab_mnt = bool(cfg.mountpoint and cfg.mountpoint.startswith("/mnt/"))
            _emit(f"Mounting {cfg.mountpoint or cfg.name}...")

            if not is_fstab_mnt and shutil.which("udisksctl"):
                # Non-fstab drives mount immediately via udisksctl to /run/media/<user>/<label>
                subprocess.run(
                    ["udisksctl", "mount", "--no-user-interaction", "-b", cfg.mapper_path],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=15,
                )

            deadline = time.time() + cfg.mount_timeout_sec
            tried_manual_mount = False
            while time.time() < deadline:
                if find_active_mountpoint(cfg):
                    break
                if not tried_manual_mount and (deadline - time.time()) < (cfg.mount_timeout_sec - 3):
                    tried_manual_mount = True
                    if is_fstab_mnt:
                        subprocess.run(
                            ["mount", cfg.mountpoint],
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                            timeout=10,
                        )
                    if not find_active_mountpoint(cfg) and shutil.which("udisksctl"):
                        subprocess.run(
                            ["udisksctl", "mount", "--no-user-interaction", "-b", cfg.mapper_path],
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                            timeout=15,
                        )
                time.sleep(0.5)

        final_status = get_status(cfg)
        if final_status.state == DriveState.MOUNTED:
            free_txt = f" ({final_status.free_gb:.0f} GB free)" if final_status.free_gb is not None else ""
            msg = f"{cfg.name} is ON and mounted at {final_status.mountpoint}{free_txt}."
            send_notification(cfg, f"{cfg.name} Ready", msg)
            return ActionResult(ok=True, code="mounted", drive_id=cfg.id, message=msg, status=final_status)

        msg = f"{cfg.name} woke up (state: {final_status.state.value}), but did not mount."
        send_notification(cfg, f"{cfg.name} Awake", msg)
        return ActionResult(ok=False, code="not_mounted", drive_id=cfg.id, message=msg, status=final_status)
    finally:
        set_operation_state(None, drive_id=cfg.id)


def power_off(
    cfg: DriveConfig,
    wait_if_busy: bool = True,
    timeout_sec: Optional[int] = None,
    on_status: Optional[Callable[[str], None]] = None,
) -> ActionResult:
    """Safely unmount, lock BitLocker, spin down platters via SCSI, and disable USB ports.

    If processes are actively using the mountpoint, warns the user and waits until
    they release the drive (or until cancelled / timeout). Never yanks a busy drive.
    """
    clear_cancel(cfg.id)
    status = get_status(cfg)

    def _emit(msg: str) -> None:
        logger.info("[%s] %s", cfg.id, msg)
        if on_status:
            on_status(msg)

    if status.state == DriveState.OFF:
        return ActionResult(
            ok=True,
            code="already_off",
            drive_id=cfg.id,
            message=f"{cfg.name} is already OFF (USB port disabled).",
            status=status,
        )

    if status.state == DriveState.STALE:
        _emit("Cleaning up stale mount/mapper and disabling USB port...")
        if cfg.mountpoint.startswith("/mnt/"):
            _run_port_helper(cfg, ["cleanup-stale", cfg.mountpoint, cfg.mapper_name])
        ok, msg = _run_port_helper(cfg, ["off", cfg.usb3_port, cfg.usb2_port])
        final = get_status(cfg)
        return ActionResult(
            ok=ok,
            code="off" if ok else "helper_error",
            drive_id=cfg.id,
            message=f"Cleaned stale mount and powered off {cfg.name}." if ok else msg,
            status=final,
        )

    wait_limit = timeout_sec if timeout_sec is not None else cfg.busy_wait_timeout_sec
    active_mnt = find_active_mountpoint(cfg) or (cfg.mountpoint if is_mounted(cfg.mountpoint) else None)

    try:
        # 1. Warn & wait if drive is busy
        if active_mnt:
            blockers = find_busy_processes(active_mnt)
            if blockers:
                names = ", ".join(sorted({b.label for b in blockers}))
                warn_msg = f"{cfg.name} is busy ({names}). Close them to continue powering off."
                _emit(f"WARNING: {warn_msg}")
                send_notification(cfg, f"⚠️ {cfg.name} is Busy", warn_msg, urgency="normal")

                if not wait_if_busy:
                    return ActionResult(
                        ok=False,
                        code="busy",
                        drive_id=cfg.id,
                        message=warn_msg,
                        status=get_status(cfg),
                        blockers=blockers,
                    )

                set_operation_state("waiting_busy", f"Waiting for: {names}", blockers, drive_id=cfg.id)
                deadline = time.time() + wait_limit
                last_names = names
                while time.time() < deadline:
                    if is_cancel_requested(cfg.id):
                        clear_cancel(cfg.id)
                        msg = f"Power-off cancelled while waiting for {last_names}."
                        send_notification(cfg, f"{cfg.name} Power-Off Cancelled", msg)
                        return ActionResult(ok=False, code="cancelled", drive_id=cfg.id, message=msg, status=get_status(cfg))

                    blockers = find_busy_processes(active_mnt)
                    if not blockers:
                        break

                    cur_names = ", ".join(sorted({b.label for b in blockers}))
                    if cur_names != last_names:
                        last_names = cur_names
                        set_operation_state("waiting_busy", f"Waiting for: {cur_names}", blockers, drive_id=cfg.id)
                        _emit(f"Still waiting for: {cur_names}")
                    time.sleep(cfg.busy_poll_interval_sec)
                else:
                    msg = f"Timed out waiting for {last_names} to release {active_mnt}. Drive remains ON."
                    send_notification(cfg, f"{cfg.name} Power-Off Timed Out", msg, urgency="critical")
                    return ActionResult(
                        ok=False,
                        code="busy_timeout",
                        drive_id=cfg.id,
                        message=msg,
                        status=get_status(cfg),
                        blockers=blockers,
                    )

        # 2. Unmount cleanly
        if active_mnt:
            set_operation_state("powering_off", f"Unmounting {cfg.name}...", drive_id=cfg.id)
            _emit(f"Unmounting {active_mnt}...")
            ok, umount_msg = _unmount_drive(cfg)
            if not ok:
                blockers = find_busy_processes(active_mnt)
                msg = f"Could not unmount {active_mnt}: {umount_msg}"
                send_notification(cfg, f"{cfg.name} Unmount Failed", msg, urgency="critical")
                return ActionResult(
                    ok=False,
                    code="unmount_failed",
                    drive_id=cfg.id,
                    message=msg,
                    status=get_status(cfg),
                    blockers=blockers,
                )

        # 3. Lock BitLocker
        crypto_dev = resolve_crypto_device(cfg)
        set_operation_state("powering_off", f"Locking {cfg.name}...", drive_id=cfg.id)
        _emit("Locking BitLocker volume...")
        ok, lock_msg = _lock_drive(cfg, crypto_dev)
        if not ok:
            msg = f"Could not lock BitLocker: {lock_msg}"
            send_notification(cfg, f"{cfg.name} Lock Failed", msg, urgency="critical")
            return ActionResult(ok=False, code="lock_failed", drive_id=cfg.id, message=msg, status=get_status(cfg))

        # 4. Safe SCSI spin-down & head park via udisksctl power-off
        disk_dev = resolve_disk_device(cfg)
        if disk_dev and shutil.which("udisksctl"):
            set_operation_state("powering_off", f"Spinning down {cfg.name}...", drive_id=cfg.id)
            _emit(f"Spinning down platters cleanly ({disk_dev})...")
            res = subprocess.run(
                ["udisksctl", "power-off", "--no-user-interaction", "-b", disk_dev],
                capture_output=True,
                text=True,
                timeout=25,
            )
            if res.returncode != 0:
                logger.warning("udisksctl power-off returned %s: %s", res.returncode, res.stderr.strip())
            time.sleep(2.0)

        # 5. Disable USB ports (USB3 + USB2 companion)
        set_operation_state("powering_off", f"Disabling USB port for {cfg.name}...", drive_id=cfg.id)
        _emit(f"Disabling USB port ({cfg.usb3_port} + {cfg.usb2_port})...")
        ok, port_msg = _run_port_helper(cfg, ["off", cfg.usb3_port, cfg.usb2_port])
        if not ok:
            msg = f"Drive spun down, but failed to disable USB port: {port_msg}"
            send_notification(cfg, f"{cfg.name} Port Disable Failed", msg, urgency="critical")
            return ActionResult(ok=False, code="helper_error", drive_id=cfg.id, message=msg, status=get_status(cfg))

        final_status = get_status(cfg)
        msg = f"{cfg.name} safely spun down and USB port disabled."
        send_notification(cfg, f"{cfg.name} Powered Off", msg)
        return ActionResult(ok=True, code="off", drive_id=cfg.id, message=msg, status=final_status)
    finally:
        set_operation_state(None, drive_id=cfg.id)


def toggle_drive(
    cfg: DriveConfig,
    prompt_gui: bool = False,
    on_status: Optional[Callable[[str], None]] = None,
) -> ActionResult:
    """Toggle a single drive ON if currently OFF/LOCKED/DISCONNECTED, or OFF if MOUNTED/UNLOCKED."""
    status = get_status(cfg)
    if status.state in (DriveState.MOUNTED, DriveState.UNLOCKED, DriveState.STALE):
        return power_off(cfg, wait_if_busy=True, on_status=on_status)
    return power_on(cfg, auto_unlock=True, prompt_gui=prompt_gui, on_status=on_status)

"""GNOME Keyring integration for UziDrive BitLocker auto-unlock."""

from __future__ import annotations

import os
import shutil
import subprocess
from typing import Optional

KEYRING_SERVICE = "uzidrive"


def _session_env() -> dict[str, str]:
    """Ensure DBUS_SESSION_BUS_ADDRESS is set for Secret Service access."""
    env = dict(os.environ)
    if not env.get("DBUS_SESSION_BUS_ADDRESS"):
        uid = os.getuid()
        bus_path = f"/run/user/{uid}/bus"
        if os.path.exists(bus_path):
            env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus_path}"
    return env


def _secret_tool_lookup(attrs: list[str]) -> Optional[str]:
    if not shutil.which("secret-tool"):
        return None
    try:
        res = subprocess.run(
            ["secret-tool", "lookup", *attrs],
            capture_output=True,
            text=True,
            timeout=5,
            env=_session_env(),
        )
        if res.returncode == 0 and res.stdout:
            # Strip trailing newline only if present; preserve exact passphrase characters
            return res.stdout.rstrip("\r\n")
    except (OSError, subprocess.SubprocessError):
        pass
    return None


def get_passphrase(crypto_uuid: str) -> Optional[str]:
    """Look up the BitLocker passphrase in GNOME Keyring.

    Checks UziDrive's dedicated keyring entry first, then falls back to
    standard GNOME/GVfs LUKS/BitLocker entries matching the partition UUID.
    """
    candidates = [
        ["service", KEYRING_SERVICE, "uuid", crypto_uuid],
        ["gvfs-luks-uuid", crypto_uuid],
        ["uuid", crypto_uuid],
    ]
    for attrs in candidates:
        secret = _secret_tool_lookup(attrs)
        if secret:
            return secret
    return None


def has_passphrase(crypto_uuid: str) -> bool:
    """Return True if a passphrase for this drive exists in GNOME Keyring."""
    return get_passphrase(crypto_uuid) is not None


def store_passphrase(crypto_uuid: str, drive_name: str, passphrase: str) -> None:
    """Store the BitLocker passphrase in GNOME Keyring (login keyring)."""
    if not shutil.which("secret-tool"):
        raise RuntimeError("secret-tool is not installed (install libsecret).")
    if not passphrase:
        raise ValueError("Passphrase cannot be empty.")

    label = f"UziDrive BitLocker ({drive_name})"
    res = subprocess.run(
        [
            "secret-tool",
            "store",
            f"--label={label}",
            "service",
            KEYRING_SERVICE,
            "uuid",
            crypto_uuid,
        ],
        input=passphrase,
        capture_output=True,
        text=True,
        timeout=10,
        env=_session_env(),
    )
    if res.returncode != 0:
        err = res.stderr.strip() or "unknown secret-tool error"
        raise RuntimeError(f"Failed to store passphrase in GNOME Keyring: {err}")


def clear_passphrase(crypto_uuid: str) -> bool:
    """Remove UziDrive's stored passphrase from GNOME Keyring."""
    if not shutil.which("secret-tool"):
        return False
    res = subprocess.run(
        ["secret-tool", "clear", "service", KEYRING_SERVICE, "uuid", crypto_uuid],
        capture_output=True,
        text=True,
        timeout=5,
        env=_session_env(),
    )
    return res.returncode == 0


def prompt_passphrase_gui(drive_name: str) -> Optional[str]:
    """Prompt for the BitLocker passphrase using a native desktop dialog."""
    env = _session_env()
    if shutil.which("zenity"):
        res = subprocess.run(
            [
                "zenity",
                "--password",
                f"--title=UziDrive — Unlock {drive_name}",
            ],
            capture_output=True,
            text=True,
            env=env,
        )
        if res.returncode == 0 and res.stdout.strip():
            return res.stdout.rstrip("\r\n")
        return None

    # Fallback: minimal GTK dialog via PyGObject
    script = (
        "import gi, sys\n"
        "gi.require_version('Gtk', '3.0')\n"
        "from gi.repository import Gtk\n"
        f"dlg = Gtk.Dialog(title='UziDrive — Unlock {drive_name}')\n"
        "dlg.add_buttons(Gtk.STOCK_CANCEL, Gtk.ResponseType.CANCEL, Gtk.STOCK_OK, Gtk.ResponseType.OK)\n"
        "dlg.set_default_response(Gtk.ResponseType.OK)\n"
        "box = dlg.get_content_area()\n"
        "box.set_spacing(8)\n"
        "box.set_margin_top(12); box.set_margin_bottom(12); box.set_margin_start(12); box.set_margin_end(12)\n"
        "lbl = Gtk.Label(label='Enter BitLocker passphrase (will be saved encrypted in GNOME Keyring):')\n"
        "entry = Gtk.Entry()\n"
        "entry.set_visibility(False)\n"
        "entry.set_activates_default(True)\n"
        "box.add(lbl); box.add(entry)\n"
        "dlg.show_all()\n"
        "resp = dlg.run()\n"
        "text = entry.get_text()\n"
        "dlg.destroy()\n"
        "if resp == Gtk.ResponseType.OK and text:\n"
        "    sys.stdout.write(text)\n"
        "    sys.exit(0)\n"
        "sys.exit(1)\n"
    )
    res = subprocess.run(
        ["/usr/bin/python3", "-c", script],
        capture_output=True,
        text=True,
        env=env,
    )
    if res.returncode == 0 and res.stdout:
        return res.stdout.rstrip("\r\n")
    return None

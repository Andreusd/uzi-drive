#!/usr/bin/env python3
"""Command-line interface for UziDrive."""

from __future__ import annotations

import argparse
import getpass
import json
import sys

from .config import CONFIG_PATH, load_config
from .controller import (
    DriveState,
    get_status,
    power_off,
    power_on,
    request_cancel,
    toggle_drive,
)
from .keyring import clear_passphrase, has_passphrase, prompt_passphrase_gui, store_passphrase


def _print_status_human(status) -> None:
    icons = {
        DriveState.MOUNTED: "🟢 ON & Mounted",
        DriveState.UNLOCKED: "🟡 ON (Unlocked, Not Mounted)",
        DriveState.LOCKED: "🟡 ON (Locked — BitLocker)",
        DriveState.OFF: "⚫ OFF (USB Port Disabled)",
        DriveState.DISCONNECTED: "⚪ Disconnected (Cable Unplugged)",
        DriveState.STALE: "🔴 Stale Mount (Needs Cleanup)",
    }
    print(f"{status.name}: {icons.get(status.state, status.state.value)}")
    if status.disk_device:
        print(f"  Device:     {status.disk_device}")
    if status.state == DriveState.MOUNTED:
        print(f"  Mountpoint: {status.mountpoint}")
        if status.total_gb is not None:
            print(f"  Space:      {status.used_gb:.1f} GB used / {status.free_gb:.1f} GB free ({status.total_gb:.1f} GB total)")
        if status.busy_processes:
            apps = ", ".join(f"{b.label} (PID {b.pid})" for b in status.busy_processes)
            print(f"  Busy by:    {apps}")
        else:
            print("  Busy by:    None (safe to power off)")
    print(f"  Keyring:    {'Saved' if status.keyring_saved else 'Not saved'}")
    if status.operation:
        print(f"  Active op:  {status.operation.get('action')} — {status.operation.get('message')}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="uzidrive",
        description="UziDrive — Programmatic power & BitLocker auto-unlock control for your external HDD.",
    )
    parser.add_argument("--json", action="store_true", help="Output structured JSON")
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("status", help="Show current drive state, free space, and busy apps")

    p_on = sub.add_parser("on", help="Enable USB port, wake drive, unlock BitLocker, and mount")
    p_on.add_argument("--no-unlock", action="store_true", help="Wake USB port without unlocking BitLocker")
    p_on.add_argument("--gui-prompt", action="store_true", help="Prompt via GUI dialog if password not in keyring")

    p_off = sub.add_parser("off", help="Safely unmount, lock, spin down, and disable USB port")
    p_off.add_argument("--no-wait", action="store_true", help="Return immediately with busy warning instead of waiting")
    p_off.add_argument("--timeout", type=int, default=None, help="Max seconds to wait if drive is busy")

    p_toggle = sub.add_parser("toggle", help="Toggle drive ON or OFF")
    p_toggle.add_argument("--gui-prompt", action="store_true", help="Prompt via GUI dialog if unlocking without saved password")

    sub.add_parser("cancel", help="Cancel an in-progress busy wait during power-off")

    p_pw = sub.add_parser("set-password", help="Save the BitLocker passphrase in GNOME Keyring")
    p_pw.add_argument("--gui", action="store_true", help="Use graphical password dialog")
    p_pw.add_argument("--stdin", action="store_true", help="Read passphrase from stdin")

    sub.add_parser("clear-password", help="Remove saved BitLocker passphrase from GNOME Keyring")
    sub.add_parser("config-path", help="Print path to config.json")
    sub.add_parser("tray", help="Launch the system tray indicator in foreground")

    args = parser.parse_args(argv)
    cfg = load_config()

    def _emit(msg: str) -> None:
        if not args.json:
            print(msg, flush=True)

    if args.command == "config-path":
        print(CONFIG_PATH)
        return 0

    if args.command == "status":
        st = get_status(cfg, include_keyring=True)
        if args.json:
            print(json.dumps(st.to_dict(), indent=2))
        else:
            _print_status_human(st)
        return 0

    if args.command == "on":
        res = power_on(cfg, auto_unlock=not args.no_unlock, prompt_gui=args.gui_prompt, on_status=_emit)
        if args.json:
            print(json.dumps(res.to_dict(), indent=2))
        else:
            print(res.message)
        return 0 if res.ok else 1

    if args.command == "off":
        res = power_off(cfg, wait_if_busy=not args.no_wait, timeout_sec=args.timeout, on_status=_emit)
        if args.json:
            print(json.dumps(res.to_dict(), indent=2))
        else:
            print(res.message)
        return 0 if res.ok else (2 if res.code == "busy" else 1)

    if args.command == "toggle":
        res = toggle_drive(cfg, prompt_gui=args.gui_prompt, on_status=_emit)
        if args.json:
            print(json.dumps(res.to_dict(), indent=2))
        else:
            print(res.message)
        return 0 if res.ok else 1

    if args.command == "cancel":
        request_cancel()
        if args.json:
            print(json.dumps({"ok": True, "message": "Cancel requested"}))
        else:
            print("Cancel requested for any waiting power-off operation.")
        return 0

    if args.command == "set-password":
        if args.stdin:
            pw = sys.stdin.read().rstrip("\r\n")
        elif args.gui:
            pw = prompt_passphrase_gui(cfg.name) or ""
        else:
            pw = getpass.getpass(f"Enter BitLocker passphrase for {cfg.name}: ")
        if not pw:
            print("Cancelled — no passphrase entered.", file=sys.stderr)
            return 1
        store_passphrase(cfg.crypto_uuid, cfg.name, pw)
        print(f"Saved BitLocker passphrase for {cfg.name} in GNOME Keyring (login keyring).")
        return 0

    if args.command == "clear-password":
        ok = clear_passphrase(cfg.crypto_uuid)
        print("Removed passphrase from GNOME Keyring." if ok else "No UziDrive passphrase found.")
        return 0

    if args.command == "tray":
        from .tray import run_tray

        run_tray()
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())

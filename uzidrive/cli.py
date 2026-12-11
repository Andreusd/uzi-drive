#!/usr/bin/env python3
"""Command-line interface for UziDrive (multi-drive support)."""

from __future__ import annotations

import argparse
import getpass
import json
import sys

from .config import CONFIG_PATH, DriveConfig, load_app_config, resolve_drive
from .controller import (
    ActionResult,
    DriveState,
    DriveStatus,
    get_status,
    power_off,
    power_on,
    request_cancel,
    toggle_drive,
)
from .keyring import clear_passphrase, prompt_passphrase_gui, store_passphrase


def _print_status_human(status: DriveStatus) -> None:
    icons = {
        DriveState.MOUNTED: "🟢 ON & Mounted",
        DriveState.UNLOCKED: "🟡 ON (Unlocked, Not Mounted)",
        DriveState.LOCKED: "🟡 ON (Locked — BitLocker)",
        DriveState.OFF: "⚫ OFF (USB Port Disabled)",
        DriveState.DISCONNECTED: "⚪ Disconnected (Cable Unplugged)",
        DriveState.STALE: "🔴 Stale Mount (Needs Cleanup)",
    }
    print(f"{status.name} [{status.drive_id}]: {icons.get(status.state, status.state.value)}")
    if status.disk_device:
        print(f"  Device:     {status.disk_device}")
    if status.state == DriveState.MOUNTED:
        print(f"  Mountpoint: {status.mountpoint}")
        if status.total_gb is not None:
            print(
                f"  Space:      {status.used_gb:.1f} GB used / {status.free_gb:.1f} GB free ({status.total_gb:.1f} GB total)"
            )
        if status.busy_processes:
            apps = ", ".join(f"{b.label} (PID {b.pid})" for b in status.busy_processes)
            print(f"  Busy by:    {apps}")
        else:
            print("  Busy by:    None (safe to power off)")
    print(f"  Keyring:    {'Saved' if status.keyring_saved else 'Not saved'}")
    if status.operation:
        print(f"  Active op:  {status.operation.get('action')} — {status.operation.get('message')}")


def _select_targets(app_cfg, drive_arg: str | None, all_flag: bool) -> list[DriveConfig]:
    if all_flag:
        return list(app_cfg.drives)
    return [resolve_drive(app_cfg, drive_arg)]


def _output_results(results: list[ActionResult], as_json: bool) -> int:
    if as_json:
        if len(results) == 1:
            print(json.dumps(results[0].to_dict(), indent=2))
        else:
            payload = {
                "ok": all(r.ok for r in results),
                "results": [r.to_dict() for r in results],
            }
            print(json.dumps(payload, indent=2))
    else:
        for r in results:
            print(r.message)

    if all(r.ok for r in results):
        return 0
    if any(r.code == "busy" for r in results):
        return 2
    return 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="uzidrive",
        description="UziDrive — Programmatic multi-drive power & BitLocker auto-unlock control.",
    )
    parser.add_argument("--json", action="store_true", help="Output structured JSON")
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("list", help="List configured drives")

    p_status = sub.add_parser("status", help="Show drive state, free space, and busy apps")
    p_status.add_argument("drive", nargs="?", default=None, help="Drive ID or name (omit to show all drives)")

    p_on = sub.add_parser("on", help="Enable USB port, wake drive, unlock BitLocker, and mount")
    p_on.add_argument("drive", nargs="?", default=None, help="Drive ID or name")
    p_on.add_argument("--all", action="store_true", help="Turn ON all configured drives")
    p_on.add_argument("--no-unlock", action="store_true", help="Wake USB port without unlocking BitLocker")
    p_on.add_argument("--gui-prompt", action="store_true", help="Prompt via GUI dialog if password not in keyring")

    p_off = sub.add_parser("off", help="Safely unmount, lock, spin down, and disable USB port")
    p_off.add_argument("drive", nargs="?", default=None, help="Drive ID or name")
    p_off.add_argument("--all", action="store_true", help="Power OFF all configured drives")
    p_off.add_argument("--no-wait", action="store_true", help="Return immediately with busy warning instead of waiting")
    p_off.add_argument("--timeout", type=int, default=None, help="Max seconds to wait if drive is busy")

    p_toggle = sub.add_parser("toggle", help="Toggle a drive ON or OFF")
    p_toggle.add_argument("drive", nargs="?", default=None, help="Drive ID or name")
    p_toggle.add_argument("--gui-prompt", action="store_true", help="Prompt via GUI dialog if unlocking without saved password")

    p_cancel = sub.add_parser("cancel", help="Cancel an in-progress busy wait during power-off")
    p_cancel.add_argument("drive", nargs="?", default=None, help="Drive ID or name (omit to cancel all)")

    p_pw = sub.add_parser("set-password", help="Save the BitLocker passphrase in GNOME Keyring")
    p_pw.add_argument("drive", nargs="?", default=None, help="Drive ID or name")
    p_pw.add_argument("--all", action="store_true", help="Save the same passphrase for all configured drives")
    p_pw.add_argument("--gui", action="store_true", help="Use graphical password dialog")
    p_pw.add_argument("--stdin", action="store_true", help="Read passphrase from stdin")

    p_cpw = sub.add_parser("clear-password", help="Remove saved BitLocker passphrase from GNOME Keyring")
    p_cpw.add_argument("drive", nargs="?", default=None, help="Drive ID or name")

    sub.add_parser("config-path", help="Print path to config.json")
    sub.add_parser("tray", help="Launch the system tray indicator in foreground")

    p_serve = sub.add_parser("serve", help="Run the UziDrive web server (and optional tray)")
    p_serve.add_argument("--host", default=None, help="Bind host (default from config: 0.0.0.0)")
    p_serve.add_argument("--port", type=int, default=None, help="Bind port (default from config: 8001)")
    p_serve.add_argument("--no-tray", action="store_true", help="Run web server without system tray")

    args = parser.parse_args(argv)
    app_cfg = load_app_config()

    def _emit(msg: str) -> None:
        if not args.json:
            print(msg, flush=True)

    if args.command == "config-path":
        print(CONFIG_PATH)
        return 0

    if args.command == "list":
        if args.json:
            print(
                json.dumps(
                    [
                        {"id": d.id, "name": d.name, "mountpoint": d.mountpoint, "usb3_port": d.usb3_port}
                        for d in app_cfg.drives
                    ],
                    indent=2,
                )
            )
        else:
            for d in app_cfg.drives:
                print(f"{d.id:14s}  {d.name}  ({d.mountpoint}, port {d.usb3_port})")
        return 0

    if args.command == "status":
        try:
            targets = [resolve_drive(app_cfg, args.drive)] if args.drive else list(app_cfg.drives)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 2

        statuses = [get_status(d, include_keyring=True) for d in targets]
        if args.json:
            if args.drive or len(statuses) == 1:
                print(json.dumps(statuses[0].to_dict(), indent=2))
            else:
                print(json.dumps({"drives": [s.to_dict() for s in statuses]}, indent=2))
        else:
            for i, st in enumerate(statuses):
                if i > 0:
                    print("")
                _print_status_human(st)
        return 0

    if args.command == "on":
        try:
            targets = _select_targets(app_cfg, args.drive, args.all)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 2

        results = [
            power_on(d, auto_unlock=not args.no_unlock, prompt_gui=args.gui_prompt, on_status=_emit)
            for d in targets
        ]
        return _output_results(results, args.json)

    if args.command == "off":
        try:
            targets = _select_targets(app_cfg, args.drive, args.all)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 2

        results = [
            power_off(d, wait_if_busy=not args.no_wait, timeout_sec=args.timeout, on_status=_emit)
            for d in targets
        ]
        return _output_results(results, args.json)

    if args.command == "toggle":
        try:
            target = resolve_drive(app_cfg, args.drive)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 2

        res = toggle_drive(target, prompt_gui=args.gui_prompt, on_status=_emit)
        return _output_results([res], args.json)

    if args.command == "cancel":
        if args.drive:
            try:
                target = resolve_drive(app_cfg, args.drive)
            except ValueError as exc:
                print(str(exc), file=sys.stderr)
                return 2
            request_cancel(target.id)
            msg = f"Cancel requested for {target.name}."
        else:
            for d in app_cfg.drives:
                request_cancel(d.id)
            request_cancel(None)
            msg = "Cancel requested for all waiting power-off operations."

        if args.json:
            print(json.dumps({"ok": True, "message": msg}))
        else:
            print(msg)
        return 0

    if args.command == "set-password":
        try:
            targets = _select_targets(app_cfg, args.drive, args.all)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 2

        label = ", ".join(d.name for d in targets)
        if args.stdin:
            pw = sys.stdin.read().rstrip("\r\n")
        elif args.gui:
            pw = prompt_passphrase_gui(label) or ""
        else:
            pw = getpass.getpass(f"Enter BitLocker passphrase for {label}: ")
        if not pw:
            print("Cancelled — no passphrase entered.", file=sys.stderr)
            return 1
        for d in targets:
            store_passphrase(d.crypto_uuid, d.name, pw)
            print(f"Saved BitLocker passphrase for {d.name} [{d.id}] in GNOME Keyring (login keyring).")
        return 0

    if args.command == "clear-password":
        try:
            target = resolve_drive(app_cfg, args.drive)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 2
        ok = clear_passphrase(target.crypto_uuid)
        print(f"Removed passphrase for {target.name}." if ok else f"No UziDrive passphrase found for {target.name}.")
        return 0

    if args.command == "tray":
        from .tray import run_tray

        run_tray()
        return 0

    if args.command == "serve":
        from .server import run_server

        run_server(host=args.host, port=args.port, enable_tray=not args.no_tray)
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Native Linux system tray indicator (StatusNotifierItem + DBusMenu) for UziDrive."""

from __future__ import annotations

import logging
import os
import shutil
import subprocess
import sys
import threading
from pathlib import Path
from typing import Callable, Optional

# Allow running directly as a script (`python3 uzidrive/tray.py`) or module (`python3 -m uzidrive.tray`)
PROJECT_ROOT = Path(__file__).resolve().parent.parent
if str(PROJECT_ROOT) not in sys.path:
    sys.path.insert(0, str(PROJECT_ROOT))

from uzidrive.config import CONFIG_PATH, DriveConfig, load_config
from uzidrive.controller import (
    DriveState,
    DriveStatus,
    get_status,
    power_off,
    power_on,
    request_cancel,
    send_notification,
)
from uzidrive.keyring import has_passphrase, prompt_passphrase_gui, store_passphrase

logger = logging.getLogger("uzidrive.tray")
ICONS_DIR = str(PROJECT_ROOT / "icons")

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib


class StatusNotifierItem(dbus.service.Object):
    """Implements org.kde.StatusNotifierItem D-Bus interface."""

    def __init__(self, bus: dbus.Bus, object_path: str, menu_path: str, app: "UziDriveTrayApp"):
        super().__init__(bus, object_path)
        self.menu_path = menu_path
        self.app = app
        self.icon_name = "uzidrive-off"
        self.title = "UziDrive: Checking..."
        self.status = "Active"

    @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="ss", out_signature="v")
    def Get(self, interface: str, prop: str):
        mapping = self.GetAll(interface)
        return mapping.get(prop, "")

    @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="s", out_signature="a{sv}")
    def GetAll(self, interface: str):
        return {
            "Category": "Hardware",
            "Id": "uzidrive",
            "Title": self.title,
            "Status": self.status,
            "IconName": self.icon_name,
            "IconThemePath": ICONS_DIR,
            "Menu": dbus.ObjectPath(self.menu_path),
            "ItemIsMenu": False,
        }

    @dbus.service.signal("org.kde.StatusNotifierItem")
    def NewIcon(self):
        pass

    @dbus.service.signal("org.kde.StatusNotifierItem")
    def NewStatus(self, status: str):
        pass

    @dbus.service.signal("org.kde.StatusNotifierItem")
    def NewTitle(self):
        pass

    @dbus.service.method("org.kde.StatusNotifierItem", in_signature="ii", out_signature="")
    def Activate(self, x: int = 0, y: int = 0):
        self.app.on_activate()

    @dbus.service.method("org.kde.StatusNotifierItem", in_signature="ii", out_signature="")
    def SecondaryActivate(self, x: int = 0, y: int = 0):
        pass

    @dbus.service.method("org.kde.StatusNotifierItem", in_signature="is", out_signature="")
    def Scroll(self, delta: int, orientation: str):
        pass

    def update_icon(self, icon_name: str, title: str) -> bool:
        changed = False
        if self.icon_name != icon_name:
            self.icon_name = icon_name
            self.NewIcon()
            changed = True
        if self.title != title:
            self.title = title
            self.NewTitle()
            changed = True
        return changed


class DBusMenu(dbus.service.Object):
    """Implements com.canonical.dbusmenu D-Bus interface for GNOME top-panel dropdown."""

    # Fixed, non-overlapping item IDs so GNOME AppIndicator never reuses a cached
    # separator widget for a clickable item when dynamic rows appear/disappear.
    ID_HEADER = 10
    ID_SEP_TOP = 20
    ID_DRIVE = 13
    ID_STATUS = 11
    ID_BUSY = 12
    ID_ACT_ON = 30
    ID_ACT_UNLOCK = 31
    ID_ACT_OFF = 32
    ID_ACT_OPEN = 33
    ID_ACT_CANCEL = 34
    ID_ACT_PROGRESS = 35
    ID_ACT_CLEAN_OFF = 36
    ID_ACT_CLEAN_ON = 37
    ID_SEP_MID = 40
    ID_UTIL_PW = 50
    ID_UTIL_LOGS = 51
    ID_UTIL_CFG = 52
    ID_UTIL_RESTART = 53

    def __init__(self, bus: dbus.Bus, object_path: str, app: "UziDriveTrayApp"):
        super().__init__(bus, object_path)
        self.app = app
        self.revision = 1
        self.callbacks: dict[int, Callable[[], None]] = {
            self.ID_ACT_ON: self.app.turn_on_async,
            self.ID_ACT_UNLOCK: self.app.turn_on_async,
            self.ID_ACT_OFF: self.app.turn_off_async,
            self.ID_ACT_OPEN: self.app.open_mountpoint,
            self.ID_ACT_CANCEL: self.app.cancel_action,
            self.ID_ACT_CLEAN_OFF: self.app.turn_off_async,
            self.ID_ACT_CLEAN_ON: self.app.turn_on_async,
            self.ID_UTIL_PW: self.app.save_password_dialog_async,
            self.ID_UTIL_LOGS: open_terminal_logs,
            self.ID_UTIL_CFG: open_config_file,
            self.ID_UTIL_RESTART: self.app.restart_service,
        }

    def _make_item_props(self, label: str, enabled: bool = True) -> dbus.Dictionary:
        return dbus.Dictionary(
            {
                "type": dbus.String("standard", variant_level=1),
                "label": dbus.String(label, variant_level=1),
                "enabled": dbus.Boolean(enabled, variant_level=1),
                "visible": dbus.Boolean(True, variant_level=1),
            },
            signature="sv",
        )

    def _make_separator_props(self) -> dbus.Dictionary:
        return dbus.Dictionary(
            {
                "type": dbus.String("separator", variant_level=1),
                "label": dbus.String("", variant_level=1),
                "visible": dbus.Boolean(True, variant_level=1),
            },
            signature="sv",
        )

    def _build_menu_items(self) -> list[tuple[int, dbus.Dictionary]]:
        items: list[tuple[int, dbus.Dictionary]] = []

        st = self.app.last_status
        op = st.operation if st else None

        # 1. Header
        items.append((self.ID_HEADER, self._make_item_props("💾 UziDrive - External Drive Control", enabled=False)))
        items.append((self.ID_SEP_TOP, self._make_separator_props()))

        # 2. Drive section header + indented status & actions
        items.append((self.ID_DRIVE, self._make_item_props(f"💿 {self.app.cfg.name}", enabled=False)))

        if op:
            op_msg = op.get("message") or op.get("action")
            items.append((self.ID_STATUS, self._make_item_props(f"    ⏳ {op_msg}", enabled=False)))
        elif st:
            state_lines = {
                DriveState.MOUNTED: "🟢 ON & Mounted",
                DriveState.UNLOCKED: "🟡 ON (Unlocked, Not Mounted)",
                DriveState.LOCKED: "🟡 Connected (Locked)",
                DriveState.OFF: "⚫ OFF (USB Port Disabled)",
                DriveState.DISCONNECTED: "⚪ Unplugged / Disconnected",
                DriveState.STALE: "🔴 Stale Mount (Needs Cleanup)",
            }
            line = state_lines.get(st.state, st.state.value)
            if st.state == DriveState.MOUNTED and st.free_gb is not None:
                line = f"🟢 ON — {st.free_gb:.0f} GB free / {st.total_gb:.0f} GB"
            items.append((self.ID_STATUS, self._make_item_props(f"    {line}", enabled=False)))

            if st.state == DriveState.MOUNTED and st.busy_processes:
                apps = ", ".join(sorted({b.label for b in st.busy_processes}))
                items.append((self.ID_BUSY, self._make_item_props(f"    ⚠️ In use by: {apps}", enabled=False)))

        # 3. Primary Drive Actions (sub-options under the drive)
        if op and op.get("action") == "waiting_busy":
            items.append((self.ID_ACT_CANCEL, self._make_item_props("    ❌ Cancel Power-Off", enabled=True)))
        elif op:
            items.append((self.ID_ACT_PROGRESS, self._make_item_props("    ⏳ Operation in progress...", enabled=False)))
        elif st:
            if st.state in (DriveState.OFF, DriveState.DISCONNECTED):
                items.append((self.ID_ACT_ON, self._make_item_props("    ⚡ Turn ON & Mount Drive", enabled=True)))
            elif st.state in (DriveState.LOCKED, DriveState.UNLOCKED):
                items.append((self.ID_ACT_UNLOCK, self._make_item_props("    🔓 Unlock & Mount Drive", enabled=True)))
                items.append((self.ID_ACT_OFF, self._make_item_props("    ⏻ Power OFF Drive", enabled=True)))
            elif st.state == DriveState.MOUNTED:
                items.append((self.ID_ACT_OFF, self._make_item_props("    ⏻ Power OFF Drive", enabled=True)))
                items.append((self.ID_ACT_OPEN, self._make_item_props(f"    📂 Open {self.app.cfg.mountpoint}", enabled=True)))
            elif st.state == DriveState.STALE:
                items.append((self.ID_ACT_CLEAN_OFF, self._make_item_props("    🧹 Clean Stale Mount & Power OFF", enabled=True)))
                items.append((self.ID_ACT_CLEAN_ON, self._make_item_props("    ⚡ Clean & Turn ON Drive", enabled=True)))

        items.append((self.ID_SEP_MID, self._make_separator_props()))

        # 4. Utility Actions
        if not self.app.keyring_saved:
            items.append((self.ID_UTIL_PW, self._make_item_props("🔑 Save BitLocker Password to Keyring", enabled=True)))

        items.append((self.ID_UTIL_LOGS, self._make_item_props("📋 View Live Logs (Terminal)", enabled=True)))
        items.append((self.ID_UTIL_CFG, self._make_item_props("⚙️ Edit Configuration", enabled=True)))
        items.append((self.ID_UTIL_RESTART, self._make_item_props("🔄 Restart Service", enabled=True)))

        return items

    @dbus.service.method("com.canonical.dbusmenu", in_signature="iias", out_signature="u(ia{sv}av)")
    def GetLayout(self, parent_id: int, recursion_depth: int, property_names: list):
        empty_children = dbus.Array([], signature="v")
        menu_items = self._build_menu_items()

        if int(parent_id) != 0:
            items_by_id = dict(menu_items)
            props = items_by_id.get(int(parent_id), dbus.Dictionary({}, signature="sv"))
            return (dbus.UInt32(self.revision), (dbus.Int32(parent_id), props, empty_children))

        children = [
            (dbus.Int32(item_id), props, empty_children)
            for item_id, props in menu_items
        ]
        root_props = dbus.Dictionary(
            {"children-display": dbus.String("submenu", variant_level=1)},
            signature="sv",
        )
        root = (dbus.Int32(0), root_props, dbus.Array(children, signature="(ia{sv}av)"))
        return (dbus.UInt32(self.revision), root)

    @dbus.service.method("com.canonical.dbusmenu", in_signature="aias", out_signature="a(ia{sv})")
    def GetGroupProperties(self, ids: list, property_names: list):
        items_by_id = dict(self._build_menu_items())
        wanted_props = set(str(p) for p in property_names) if property_names else None
        result = []
        for raw_id in ids:
            item_id = int(raw_id)
            props = items_by_id.get(item_id)
            if props is None:
                continue
            if wanted_props is not None:
                filtered = dbus.Dictionary(
                    {k: v for k, v in props.items() if str(k) in wanted_props},
                    signature="sv",
                )
            else:
                filtered = props
            result.append((dbus.Int32(item_id), filtered))
        return dbus.Array(result, signature="(ia{sv})")

    @dbus.service.method("com.canonical.dbusmenu", in_signature="is", out_signature="v")
    def GetProperty(self, id: int, name: str):
        items_by_id = dict(self._build_menu_items())
        props = items_by_id.get(int(id))
        if props and str(name) in props:
            return props[str(name)]
        return dbus.String("")

    @dbus.service.method("com.canonical.dbusmenu", in_signature="i", out_signature="b")
    def AboutToShow(self, id: int):
        return dbus.Boolean(False)

    @dbus.service.method("com.canonical.dbusmenu", in_signature="isvu", out_signature="")
    def Event(self, id: int, event_id: str, data: str, timestamp: int):
        if event_id == "clicked":
            cb = self.callbacks.get(int(id))
            if cb:
                cb()

    @dbus.service.signal("com.canonical.dbusmenu", signature="ui")
    def LayoutUpdated(self, revision: int, parent: int):
        pass

    def notify_update(self):
        self.revision += 1
        self.LayoutUpdated(self.revision, 0)


class UziDriveTrayApp:
    """Controller for the UziDrive system tray indicator."""

    def __init__(self):
        self.cfg: DriveConfig = load_config()
        self.last_status: Optional[DriveStatus] = None
        self.keyring_saved: bool = has_passphrase(self.cfg.crypto_uuid)
        self._worker_lock = threading.Lock()
        self._last_signature: Optional[tuple] = None

        dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
        self.bus = dbus.SessionBus()

        self.menu = DBusMenu(self.bus, "/MenuBar", self)
        self.sni = StatusNotifierItem(self.bus, "/StatusNotifierItem", "/MenuBar", self)

        pid = os.getpid()
        self.bus_name = dbus.service.BusName(
            f"org.kde.StatusNotifierItem-{pid}-1",
            self.bus,
        )

        self.register_tray()
        self._watch_notifier_host()
        self.refresh_state(force_menu=True)
        GLib.timeout_add_seconds(2, self.periodic_check)

    def _watch_notifier_host(self):
        """Re-register tray & refresh keyring state when GNOME Shell / StatusNotifierWatcher starts after boot."""
        def _on_owner_changed(name, old_owner, new_owner):
            if new_owner and name in ("org.kde.StatusNotifierWatcher", "org.ayatana.StatusNotifierWatcher"):
                logger.info("Detected %s startup; re-registering tray icon.", name)
                self.keyring_saved = has_passphrase(self.cfg.crypto_uuid)
                self.register_tray()
                self.refresh_state(force_menu=True)

        self.bus.add_signal_receiver(
            _on_owner_changed,
            signal_name="NameOwnerChanged",
            dbus_interface="org.freedesktop.DBus",
            bus_name="org.freedesktop.DBus",
            path="/org/freedesktop/DBus",
        )

    def register_tray(self):
        for watcher_name in ("org.kde.StatusNotifierWatcher", "org.ayatana.StatusNotifierWatcher"):
            try:
                watcher = self.bus.get_object(watcher_name, "/StatusNotifierWatcher")
                watcher.RegisterStatusNotifierItem("/StatusNotifierItem", dbus_interface=watcher_name)
                logger.info("Registered UziDrive tray with %s", watcher_name)
                return
            except Exception:
                pass
        logger.debug("StatusNotifierWatcher not found; relying on AppIndicator bus discovery.")

    def _pick_icon_and_title(self, st: DriveStatus) -> tuple[str, str]:
        if st.operation:
            msg = st.operation.get("message") or st.operation.get("action")
            return "uzidrive-busy", f"UziDrive: {msg}"

        if st.state == DriveState.MOUNTED:
            free = f" ({st.free_gb:.0f} GB free)" if st.free_gb is not None else ""
            return "uzidrive-on", f"UziDrive: {st.name} ON{free}"
        if st.state in (DriveState.LOCKED, DriveState.UNLOCKED):
            return "uzidrive-locked", f"UziDrive: {st.name} Locked"
        if st.state == DriveState.STALE:
            return "uzidrive-error", f"UziDrive: Stale Mount ({st.name})"
        if st.state == DriveState.DISCONNECTED:
            return "uzidrive-off", f"UziDrive: {st.name} Unplugged"
        return "uzidrive-off", f"UziDrive: {st.name} OFF"

    def refresh_state(self, force_menu: bool = False):
        self.cfg = load_config()
        st = get_status(self.cfg, include_keyring=False)
        self.last_status = st

        icon, title = self._pick_icon_and_title(st)
        self.sni.update_icon(icon, title)

        sig = (
            st.state.value,
            round(st.free_gb, 0) if st.free_gb is not None else None,
            tuple((b.pid, b.comm) for b in st.busy_processes),
            st.operation.get("action") if st.operation else None,
            st.operation.get("message") if st.operation else None,
            self.keyring_saved,
        )
        if force_menu or sig != self._last_signature:
            self._last_signature = sig
            self.menu.notify_update()

    def periodic_check(self) -> bool:
        try:
            self.refresh_state()
        except Exception as exc:
            logger.warning("Periodic status refresh error: %s", exc)
        return True

    def _run_in_worker(self, fn: Callable[[], None], name: str) -> None:
        if not self._worker_lock.acquire(blocking=False):
            send_notification(self.cfg, "UziDrive Busy", "Another drive operation is already running.")
            return

        def _wrapped():
            try:
                fn()
            except Exception as exc:
                logger.exception("Tray action '%s' failed", name)
                send_notification(self.cfg, "UziDrive Error", str(exc), urgency="critical")
            finally:
                self._worker_lock.release()
                GLib.idle_add(self.refresh_state, True)

        threading.Thread(target=_wrapped, name=f"UziDrive-{name}", daemon=True).start()

    def turn_on_async(self):
        logger.info("Tray action: Turn ON drive")
        self._run_in_worker(
            lambda: power_on(self.cfg, auto_unlock=True, prompt_gui=True),
            "power-on",
        )

    def turn_off_async(self):
        logger.info("Tray action: Turn OFF drive")
        self._run_in_worker(
            lambda: power_off(self.cfg, wait_if_busy=True),
            "power-off",
        )

    def cancel_action(self):
        logger.info("Tray action: Cancel waiting power-off")
        request_cancel()
        GLib.idle_add(self.refresh_state, True)

    def save_password_dialog_async(self):
        def _prompt():
            pw = prompt_passphrase_gui(self.cfg.name)
            if not pw:
                return
            store_passphrase(self.cfg.crypto_uuid, self.cfg.name, pw)
            self.keyring_saved = True
            send_notification(
                self.cfg,
                "UziDrive Keyring Updated",
                f"Saved BitLocker password for {self.cfg.name} in GNOME Keyring.",
            )

        self._run_in_worker(_prompt, "set-password")

    def open_mountpoint(self):
        if os.path.isdir(self.cfg.mountpoint):
            subprocess.Popen(["xdg-open", self.cfg.mountpoint])

    def on_activate(self):
        st = self.last_status or get_status(self.cfg)
        if st.state == DriveState.MOUNTED:
            self.open_mountpoint()
        else:
            send_notification(self.cfg, f"UziDrive — {self.cfg.name}", f"Current state: {st.state.value.upper()}")

    def restart_service(self):
        subprocess.Popen(["systemctl", "--user", "restart", "uzidrive.service"])

    def run(self):
        loop = GLib.MainLoop()
        loop.run()


def open_terminal_logs():
    cmd = ["journalctl", "--user", "-u", "uzidrive.service", "-f"]
    for term in ("ptyxis", "gnome-terminal", "xterm"):
        if shutil.which(term):
            if term in ("ptyxis", "gnome-terminal"):
                subprocess.Popen([term, "--", *cmd])
            else:
                subprocess.Popen([term, "-e", " ".join(cmd)])
            return
    subprocess.Popen(cmd)


def open_config_file():
    load_config()
    if CONFIG_PATH.exists():
        subprocess.Popen(["xdg-open", str(CONFIG_PATH)])


def run_tray():
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
    )
    # Generate icons on startup if missing
    if not (Path(ICONS_DIR) / "uzidrive-on.png").exists():
        try:
            subprocess.run(["/usr/bin/python3", str(PROJECT_ROOT / "icons" / "generate_icons.py")], check=True)
        except Exception as exc:
            logger.warning("Could not auto-generate icons: %s", exc)

    app = UziDriveTrayApp()
    app.run()


if __name__ == "__main__":
    run_tray()

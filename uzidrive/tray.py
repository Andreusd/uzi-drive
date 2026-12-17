#!/usr/bin/env python3
"""Native Linux system tray indicator (StatusNotifierItem + DBusMenu) for UziDrive (multi-drive)."""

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

from uzidrive.config import CONFIG_PATH, AppConfig, DriveConfig, load_app_config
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
    """Implements com.canonical.dbusmenu D-Bus interface for GNOME top-panel dropdown.

    Every global item and every per-drive slot uses fixed, non-overlapping D-Bus IDs
    (drive index i uses base = (i + 1) * 100) so GNOME AppIndicator never collides a
    clickable item with a cached separator when dynamic rows appear/disappear.
    """

    ID_APP_HEADER = 10
    ID_SEP_FOOTER = 9000
    ID_UTIL_WEB = 9005
    ID_UTIL_LOGS = 9010
    ID_UTIL_CFG = 9011
    ID_UTIL_RESTART = 9012

    # Per-drive offsets added to (drive_index + 1) * 100
    OFF_SEP = 0
    OFF_DRIVE = 5
    OFF_STATUS = 10
    OFF_BUSY = 11
    OFF_ACT_ON = 20
    OFF_ACT_UNLOCK = 21
    OFF_ACT_OFF = 22
    OFF_ACT_OPEN = 23
    OFF_ACT_CANCEL = 24
    OFF_ACT_PROGRESS = 25
    OFF_ACT_CLEAN_OFF = 26
    OFF_ACT_CLEAN_ON = 27
    OFF_ACT_PW = 28

    def __init__(self, bus: dbus.Bus, object_path: str, app: "UziDriveTrayApp"):
        super().__init__(bus, object_path)
        self.app = app
        self.revision = 1
        self.callbacks: dict[int, Callable[[], None]] = {}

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

    def _add_item(
        self,
        items: list[tuple[int, dbus.Dictionary]],
        item_id: int,
        label: str,
        enabled: bool = True,
        cb: Optional[Callable[[], None]] = None,
    ) -> None:
        if cb is not None:
            self.callbacks[item_id] = cb
        items.append((item_id, self._make_item_props(label, enabled=enabled)))

    def _build_drive_section(
        self,
        items: list[tuple[int, dbus.Dictionary]],
        idx: int,
        drv: DriveConfig,
        st: Optional[DriveStatus],
    ) -> None:
        base = (idx + 1) * 100
        op = st.operation if st else None

        items.append((base + self.OFF_SEP, self._make_separator_props()))
        self._add_item(items, base + self.OFF_DRIVE, f"💿 {drv.name}", enabled=False)

        # Indented live status for this drive
        if op:
            op_msg = op.get("message") or op.get("action")
            self._add_item(items, base + self.OFF_STATUS, f"    ⏳ {op_msg}", enabled=False)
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
            self._add_item(items, base + self.OFF_STATUS, f"    {line}", enabled=False)

            if st.state == DriveState.MOUNTED and st.busy_processes:
                apps = ", ".join(sorted({b.label for b in st.busy_processes}))
                self._add_item(items, base + self.OFF_BUSY, f"    ⚠️ In use by: {apps}", enabled=False)

        # Indented actions for this drive
        if op and op.get("action") == "waiting_busy":
            self._add_item(
                items,
                base + self.OFF_ACT_CANCEL,
                "    ❌ Cancel Power-Off",
                enabled=True,
                cb=lambda d=drv: self.app.cancel_action(d),
            )
        elif op:
            self._add_item(items, base + self.OFF_ACT_PROGRESS, "    ⏳ Operation in progress...", enabled=False)
        elif st:
            if st.state in (DriveState.OFF, DriveState.DISCONNECTED):
                self._add_item(
                    items,
                    base + self.OFF_ACT_ON,
                    "    ⚡ Turn ON & Mount Drive",
                    enabled=True,
                    cb=lambda d=drv: self.app.turn_on_async(d),
                )
            elif st.state in (DriveState.LOCKED, DriveState.UNLOCKED):
                self._add_item(
                    items,
                    base + self.OFF_ACT_UNLOCK,
                    "    🔓 Unlock & Mount Drive",
                    enabled=True,
                    cb=lambda d=drv: self.app.turn_on_async(d),
                )
                self._add_item(
                    items,
                    base + self.OFF_ACT_OFF,
                    "    ⏻ Power OFF Drive",
                    enabled=True,
                    cb=lambda d=drv: self.app.turn_off_async(d),
                )
            elif st.state == DriveState.MOUNTED:
                self._add_item(
                    items,
                    base + self.OFF_ACT_OFF,
                    "    ⏻ Power OFF Drive",
                    enabled=True,
                    cb=lambda d=drv: self.app.turn_off_async(d),
                )
                mnt = st.mountpoint or drv.mountpoint
                self._add_item(
                    items,
                    base + self.OFF_ACT_OPEN,
                    f"    📂 Open {mnt}",
                    enabled=True,
                    cb=lambda path=mnt: self.app.open_mountpoint(path),
                )
            elif st.state == DriveState.STALE:
                self._add_item(
                    items,
                    base + self.OFF_ACT_CLEAN_OFF,
                    "    🧹 Clean Stale Mount & Power OFF",
                    enabled=True,
                    cb=lambda d=drv: self.app.turn_off_async(d),
                )
                self._add_item(
                    items,
                    base + self.OFF_ACT_CLEAN_ON,
                    "    ⚡ Clean & Turn ON Drive",
                    enabled=True,
                    cb=lambda d=drv: self.app.turn_on_async(d),
                )

        # Only show Save Password if missing from GNOME Keyring for this drive
        if not self.app.keyring_saved.get(drv.id, False):
            self._add_item(
                items,
                base + self.OFF_ACT_PW,
                "    🔑 Save BitLocker Password to Keyring",
                enabled=True,
                cb=lambda d=drv: self.app.save_password_dialog_async(d),
            )

    def _build_menu_items(self) -> list[tuple[int, dbus.Dictionary]]:
        items: list[tuple[int, dbus.Dictionary]] = []
        self.callbacks.clear()

        # 1. Header
        self._add_item(items, self.ID_APP_HEADER, "💾 UziDrive - External Drive Control", enabled=False)

        # 2. Per-drive sections
        for idx, drv in enumerate(self.app.app_cfg.drives):
            st = self.app.last_statuses.get(drv.id)
            self._build_drive_section(items, idx, drv, st)

        # 3. Utility footer
        items.append((self.ID_SEP_FOOTER, self._make_separator_props()))
        self._add_item(items, self.ID_UTIL_WEB, "🌐 Open UziDrive Web", enabled=True, cb=self.app.open_web_ui)
        self._add_item(items, self.ID_UTIL_LOGS, "📋 View Live Logs (Terminal)", enabled=True, cb=open_terminal_logs)
        self._add_item(items, self.ID_UTIL_CFG, "⚙️ Edit Configuration", enabled=True, cb=open_config_file)
        self._add_item(items, self.ID_UTIL_RESTART, "🔄 Restart Service", enabled=True, cb=self.app.restart_service)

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
    """Controller for the UziDrive multi-drive system tray indicator."""

    POLL_ACTIVE_SEC = 2
    POLL_MOUNTED_SEC = 5
    POLL_IDLE_SEC = 15

    def __init__(self):
        self.app_cfg: AppConfig = load_app_config()
        self.last_statuses: dict[str, DriveStatus] = {}
        self.keyring_saved: dict[str, bool] = {}
        self._worker_locks: dict[str, threading.Lock] = {}
        self._locks_guard = threading.Lock()
        self._last_signature: Optional[tuple] = None
        self._cfg_mtime: Optional[float] = self._read_cfg_mtime()
        self._poll_source_id: Optional[int] = None
        self._current_poll_interval: int = 0
        self._udisks_wake_pending: bool = False

        self._refresh_keyring_cache()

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
        self._watch_udisks_events()
        self.refresh_state(force_menu=True)

    def _read_cfg_mtime(self) -> Optional[float]:
        try:
            return CONFIG_PATH.stat().st_mtime
        except OSError:
            return None

    def _reload_config_if_changed(self) -> None:
        mtime = self._read_cfg_mtime()
        if mtime != self._cfg_mtime:
            self._cfg_mtime = mtime
            new_cfg = load_app_config()
            old_ids = [d.id for d in self.app_cfg.drives]
            new_ids = [d.id for d in new_cfg.drives]
            self.app_cfg = new_cfg
            if old_ids != new_ids:
                self._refresh_keyring_cache()

    def _desired_poll_interval(self, statuses: list[DriveStatus]) -> int:
        if any(
            s.operation or s.state in (DriveState.LOCKED, DriveState.UNLOCKED, DriveState.STALE)
            for s in statuses
        ):
            return self.POLL_ACTIVE_SEC
        if any(s.state == DriveState.MOUNTED for s in statuses):
            return self.POLL_MOUNTED_SEC
        return self.POLL_IDLE_SEC

    def _update_poll_schedule(self, statuses: list[DriveStatus]) -> None:
        desired = self._desired_poll_interval(statuses)
        if desired == self._current_poll_interval and self._poll_source_id is not None:
            return
        if self._poll_source_id is not None:
            GLib.source_remove(self._poll_source_id)
        self._current_poll_interval = desired
        self._poll_source_id = GLib.timeout_add_seconds(desired, self.periodic_check)
        logger.debug("UziDrive tray poll interval set to %ds", desired)

    def _watch_udisks_events(self) -> None:
        """Wake tray promptly on USB block device add/remove/unlock/mount events."""
        try:
            sys_bus = dbus.SystemBus()
            for sig_name in ("InterfacesAdded", "InterfacesRemoved"):
                sys_bus.add_signal_receiver(
                    self._on_udisks_changed,
                    signal_name=sig_name,
                    dbus_interface="org.freedesktop.DBus.ObjectManager",
                    bus_name="org.freedesktop.UDisks2",
                    path="/org/freedesktop/UDisks2",
                )
        except Exception as exc:
            logger.debug("Could not attach UDisks2 signal watcher: %s", exc)

    def _on_udisks_changed(self, *args) -> None:
        if not self._udisks_wake_pending:
            self._udisks_wake_pending = True
            GLib.timeout_add(400, self._handle_udisks_wake)

    def _handle_udisks_wake(self) -> bool:
        self._udisks_wake_pending = False
        try:
            self.refresh_state()
        except Exception as exc:
            logger.warning("UDisks2 wake refresh error: %s", exc)
        return False

    def _refresh_keyring_cache(self) -> None:
        for drv in self.app_cfg.drives:
            self.keyring_saved[drv.id] = has_passphrase(drv.crypto_uuid)

    def _get_lock(self, drive_id: str) -> threading.Lock:
        with self._locks_guard:
            lock = self._worker_locks.get(drive_id)
            if lock is None:
                lock = threading.Lock()
                self._worker_locks[drive_id] = lock
            return lock

    def _watch_notifier_host(self):
        """Re-register tray & refresh keyring state when GNOME Shell / StatusNotifierWatcher starts after boot."""

        def _on_owner_changed(name, old_owner, new_owner):
            if new_owner and name in ("org.kde.StatusNotifierWatcher", "org.ayatana.StatusNotifierWatcher"):
                logger.info("Detected %s startup; re-registering tray icon.", name)
                self._refresh_keyring_cache()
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

    def _pick_aggregate_icon_and_title(self, statuses: list[DriveStatus]) -> tuple[str, str]:
        active_ops = [s for s in statuses if s.operation]
        if active_ops:
            s = active_ops[0]
            msg = s.operation.get("message") or s.operation.get("action")
            return "uzidrive-busy", f"UziDrive: {msg}"

        stale = [s for s in statuses if s.state == DriveState.STALE]
        if stale:
            names = ", ".join(s.name for s in stale)
            return "uzidrive-error", f"UziDrive: Stale Mount ({names})"

        mounted = [s for s in statuses if s.state == DriveState.MOUNTED]
        if mounted:
            if len(statuses) == 1:
                s = mounted[0]
                free = f" ({s.free_gb:.0f} GB free)" if s.free_gb is not None else ""
                return "uzidrive-on", f"UziDrive: {s.name} ON{free}"
            names = ", ".join(s.name for s in mounted)
            return "uzidrive-on", f"UziDrive: {len(mounted)}/{len(statuses)} ON ({names})"

        locked = [s for s in statuses if s.state in (DriveState.LOCKED, DriveState.UNLOCKED)]
        if locked:
            names = ", ".join(s.name for s in locked)
            return "uzidrive-locked", f"UziDrive: Locked ({names})"

        if len(statuses) == 1:
            s = statuses[0]
            label = "Unplugged" if s.state == DriveState.DISCONNECTED else "OFF"
            return "uzidrive-off", f"UziDrive: {s.name} {label}"
        return "uzidrive-off", f"UziDrive: All {len(statuses)} drives OFF"

    def refresh_state(self, force_menu: bool = False):
        self._reload_config_if_changed()

        statuses: list[DriveStatus] = []
        sig_parts = []
        for drv in self.app_cfg.drives:
            if drv.id not in self.keyring_saved:
                self.keyring_saved[drv.id] = has_passphrase(drv.crypto_uuid)
            st = get_status(drv, include_keyring=False)
            self.last_statuses[drv.id] = st
            statuses.append(st)
            sig_parts.append(
                (
                    drv.id,
                    drv.name,
                    st.state.value,
                    st.mountpoint,
                    round(st.free_gb, 0) if st.free_gb is not None else None,
                    tuple((b.pid, b.comm) for b in st.busy_processes),
                    st.operation.get("action") if st.operation else None,
                    st.operation.get("message") if st.operation else None,
                    self.keyring_saved.get(drv.id, False),
                )
            )

        icon, title = self._pick_aggregate_icon_and_title(statuses)
        self.sni.update_icon(icon, title)

        sig = tuple(sig_parts)
        if force_menu or sig != self._last_signature:
            self._last_signature = sig
            self.menu.notify_update()

        self._update_poll_schedule(statuses)

    def periodic_check(self) -> bool:
        try:
            self.refresh_state()
        except Exception as exc:
            logger.warning("Periodic status refresh error: %s", exc)
        return True

    def _run_for_drive(self, drv: DriveConfig, fn: Callable[[], None], name: str) -> None:
        lock = self._get_lock(drv.id)
        if not lock.acquire(blocking=False):
            send_notification(drv, f"UziDrive — {drv.name} Busy", f"An operation is already running on {drv.name}.")
            return

        def _wrapped():
            try:
                fn()
            except Exception as exc:
                logger.exception("Tray action '%s' failed for %s", name, drv.id)
                send_notification(drv, f"UziDrive — {drv.name} Error", str(exc), urgency="critical")
            finally:
                lock.release()
                GLib.idle_add(self.refresh_state, True)

        threading.Thread(target=_wrapped, name=f"UziDrive-{drv.id}-{name}", daemon=True).start()

    def turn_on_async(self, drv: DriveConfig):
        logger.info("Tray action: Turn ON %s", drv.id)
        self._run_for_drive(
            drv,
            lambda: power_on(drv, auto_unlock=True, prompt_gui=True),
            "power-on",
        )

    def turn_off_async(self, drv: DriveConfig):
        logger.info("Tray action: Turn OFF %s", drv.id)
        self._run_for_drive(
            drv,
            lambda: power_off(drv, wait_if_busy=True),
            "power-off",
        )

    def cancel_action(self, drv: DriveConfig):
        logger.info("Tray action: Cancel waiting power-off for %s", drv.id)
        request_cancel(drv.id)
        GLib.idle_add(self.refresh_state, True)

    def save_password_dialog_async(self, drv: DriveConfig):
        def _prompt():
            pw = prompt_passphrase_gui(drv.name)
            if not pw:
                return
            store_passphrase(drv.crypto_uuid, drv.name, pw)
            self.keyring_saved[drv.id] = True
            send_notification(
                drv,
                "UziDrive Keyring Updated",
                f"Saved BitLocker password for {drv.name} in GNOME Keyring.",
            )

        self._run_for_drive(drv, _prompt, "set-password")

    def open_mountpoint(self, path: str):
        if path and os.path.isdir(path):
            subprocess.Popen(["xdg-open", path])

    def open_web_ui(self):
        url = f"http://127.0.0.1:{self.app_cfg.web_port}"
        for cmd in (["xdg-open", url], ["gio", "open", url]):
            try:
                subprocess.Popen(cmd)
                return
            except Exception:
                pass

    def on_activate(self):
        self.open_web_ui()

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
    load_app_config()
    if CONFIG_PATH.exists():
        subprocess.Popen(["xdg-open", str(CONFIG_PATH)])


_ACTIVE_TRAY_APP: Optional[UziDriveTrayApp] = None


def notify_tray_refresh() -> None:
    """Thread-safe wake signal so Web API actions immediately refresh the GNOME tray."""
    app = _ACTIVE_TRAY_APP
    if app is not None:
        try:
            GLib.idle_add(app.refresh_state, True)
        except Exception:
            pass


def start_tray_in_background() -> Optional[UziDriveTrayApp]:
    """Start the native system tray indicator in a daemon thread (used by uzidrive.server)."""
    if not os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
        bus_path = f"/run/user/{os.getuid()}/bus"
        if os.path.exists(bus_path):
            os.environ["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus_path}"
        else:
            logger.info("No D-Bus session bus found; skipping system tray.")
            return None

    if not (Path(ICONS_DIR) / "uzidrive-on.png").exists():
        try:
            subprocess.run(["/usr/bin/python3", str(PROJECT_ROOT / "icons" / "generate_icons.py")], check=True)
        except Exception as exc:
            logger.warning("Could not auto-generate icons: %s", exc)

    def _run():
        global _ACTIVE_TRAY_APP
        try:
            app = UziDriveTrayApp()
            _ACTIVE_TRAY_APP = app
            app.run()
        except Exception as exc:
            logger.warning("System tray stopped: %s", exc)
        finally:
            _ACTIVE_TRAY_APP = None

    thread = threading.Thread(target=_run, name="UziDriveTray", daemon=True)
    thread.start()
    logger.info("UziDrive tray indicator started in background thread.")
    return None


def run_tray():
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
    )
    if not (Path(ICONS_DIR) / "uzidrive-on.png").exists():
        try:
            subprocess.run(["/usr/bin/python3", str(PROJECT_ROOT / "icons" / "generate_icons.py")], check=True)
        except Exception as exc:
            logger.warning("Could not auto-generate icons: %s", exc)

    app = UziDriveTrayApp()
    app.run()


if __name__ == "__main__":
    run_tray()

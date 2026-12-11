"""Unit tests for UziDrive multi-drive configuration, status detection, and busy warn-and-wait logic."""

from __future__ import annotations

import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import mock

from uzidrive.config import (
    AppConfig,
    DriveConfig,
    load_app_config,
    load_config,
    resolve_drive,
    save_app_config,
    save_config,
)
from uzidrive.controller import (
    BusyProcess,
    DriveState,
    clear_cancel,
    get_status,
    power_off,
    power_on,
    request_cancel,
)


class TestConfig(unittest.TestCase):
    def test_load_creates_default_and_roundtrips(self):
        with TemporaryDirectory() as tmp:
            cfg_path = Path(tmp) / "config.json"
            cfg = load_config(cfg_path)
            self.assertTrue(cfg_path.exists())
            self.assertEqual(cfg.mountpoint, "/mnt/External")

            cfg.name = "Custom HDD"
            save_config(cfg, cfg_path)
            reloaded = load_config(cfg_path)
            self.assertEqual(reloaded.name, "Custom HDD")
            self.assertEqual(reloaded.usb3_port, "2-0:1.0/usb2-port1")

    def test_v1_single_drive_migrates_seamlessly(self):
        with TemporaryDirectory() as tmp:
            cfg_path = Path(tmp) / "config.json"
            cfg_path.write_text(
                json.dumps(
                    {
                        "name": "Legacy Drive",
                        "mountpoint": "/mnt/Legacy",
                        "usb3_port": "2-0:1.0/usb2-port1",
                    }
                ),
                encoding="utf-8",
            )
            app_cfg = load_app_config(cfg_path)
            self.assertEqual(len(app_cfg.drives), 1)
            self.assertEqual(app_cfg.drives[0].id, "legacy-drive")
            self.assertEqual(app_cfg.drives[0].mountpoint, "/mnt/Legacy")

    def test_multi_drive_roundtrip_and_resolution(self):
        with TemporaryDirectory() as tmp:
            cfg_path = Path(tmp) / "config.json"
            d1 = DriveConfig(id="drive-a", name="Media Archive", mountpoint="/mnt/Media")
            d2 = DriveConfig(id="drive-b", name="Backup Canvio", mountpoint="/run/media/user/Backup")
            save_app_config(AppConfig(drives=[d1, d2]), cfg_path)

            loaded = load_app_config(cfg_path)
            self.assertEqual(len(loaded.drives), 2)
            self.assertEqual(resolve_drive(loaded, "drive-a").name, "Media Archive")
            self.assertEqual(resolve_drive(loaded, "canvio").id, "drive-b")
            self.assertEqual(resolve_drive(loaded, "Backup Canvio").id, "drive-b")

            with self.assertRaises(ValueError):
                resolve_drive(loaded, None)  # multiple drives require selector
            with self.assertRaises(ValueError):
                resolve_drive(loaded, "drive")  # ambiguous
            with self.assertRaises(ValueError):
                resolve_drive(loaded, "nonexistent")


class TestControllerStates(unittest.TestCase):
    def setUp(self):
        self.cfg = DriveConfig(
            id="test-drive",
            name="Test HDD",
            mountpoint="/mnt/External",
            notifications=False,
            busy_poll_interval_sec=0.01,
            busy_wait_timeout_sec=1,
        )

    @mock.patch("uzidrive.controller.find_active_mountpoint", return_value=None)
    @mock.patch("uzidrive.controller.is_mounted", return_value=False)
    @mock.patch("uzidrive.controller.os.path.exists", return_value=False)
    @mock.patch("uzidrive.controller.resolve_crypto_device", return_value=None)
    @mock.patch("uzidrive.controller.resolve_disk_device", return_value=None)
    @mock.patch("uzidrive.controller.is_port_disabled", return_value=True)
    def test_status_off(self, *_):
        st = get_status(self.cfg)
        self.assertEqual(st.state, DriveState.OFF)
        self.assertEqual(st.drive_id, "test-drive")
        self.assertTrue(st.port_disabled)

    @mock.patch("uzidrive.controller.is_mapper_stale", return_value=True)
    @mock.patch("uzidrive.controller.find_active_mountpoint", return_value="/mnt/External")
    @mock.patch("uzidrive.controller.is_mounted", return_value=True)
    @mock.patch("uzidrive.controller.os.path.exists", return_value=True)
    @mock.patch("uzidrive.controller.resolve_crypto_device", return_value=None)
    @mock.patch("uzidrive.controller.resolve_disk_device", return_value=None)
    @mock.patch("uzidrive.controller.is_port_disabled", return_value=False)
    def test_status_stale_mount(self, *_):
        st = get_status(self.cfg)
        self.assertEqual(st.state, DriveState.STALE)

    @mock.patch("uzidrive.controller.find_busy_processes")
    @mock.patch("uzidrive.controller.find_active_mountpoint", return_value="/mnt/External")
    @mock.patch("uzidrive.controller.is_mounted", return_value=True)
    @mock.patch("uzidrive.controller.get_status")
    def test_power_off_no_wait_returns_busy(self, mock_status, _mock_mnt, _mock_active, mock_busy):
        blocker = BusyProcess(pid=1234, comm="nautilus", label="Files (nautilus)")
        mock_status.return_value = mock.MagicMock(state=DriveState.MOUNTED)
        mock_busy.return_value = [blocker]

        res = power_off(self.cfg, wait_if_busy=False)
        self.assertFalse(res.ok)
        self.assertEqual(res.code, "busy")
        self.assertEqual(len(res.blockers), 1)
        self.assertEqual(res.blockers[0].label, "Files (nautilus)")

    @mock.patch("uzidrive.controller._run_port_helper", return_value=(True, "ok"))
    @mock.patch("uzidrive.controller.subprocess.run")
    @mock.patch("uzidrive.controller.resolve_disk_device", return_value="/dev/sdc")
    @mock.patch("uzidrive.controller.resolve_crypto_device", return_value="/dev/sdc2")
    @mock.patch("uzidrive.controller._lock_drive", return_value=(True, "locked"))
    @mock.patch("uzidrive.controller._unmount_drive", return_value=(True, "unmounted"))
    @mock.patch("uzidrive.controller.time.sleep", return_value=None)
    @mock.patch("uzidrive.controller.find_busy_processes")
    @mock.patch("uzidrive.controller.find_active_mountpoint", return_value="/mnt/External")
    @mock.patch("uzidrive.controller.is_mounted", return_value=True)
    @mock.patch("uzidrive.controller.get_status")
    def test_power_off_waits_until_busy_clears(
        self,
        mock_status,
        _mock_mnt,
        _mock_active,
        mock_busy,
        _mock_sleep,
        _mock_umount,
        _mock_lock,
        _mock_crypto,
        _mock_disk,
        mock_subproc,
        mock_helper,
    ):
        mock_status.side_effect = [
            mock.MagicMock(state=DriveState.MOUNTED),
            mock.MagicMock(state=DriveState.OFF),
        ]
        blocker = BusyProcess(pid=42, comm="vlc", label="VLC")
        mock_busy.side_effect = [[blocker], [blocker], []]
        mock_subproc.return_value = mock.MagicMock(returncode=0, stdout="", stderr="")

        res = power_off(self.cfg, wait_if_busy=True, timeout_sec=5)
        self.assertTrue(res.ok)
        self.assertEqual(res.code, "off")
        mock_helper.assert_called_once_with(self.cfg, ["off", self.cfg.usb3_port, self.cfg.usb2_port])

    @mock.patch("uzidrive.controller.find_busy_processes")
    @mock.patch("uzidrive.controller.find_active_mountpoint", return_value="/mnt/External")
    @mock.patch("uzidrive.controller.is_mounted", return_value=True)
    @mock.patch("uzidrive.controller.get_status")
    def test_power_off_cancel_is_per_drive(self, mock_status, _mock_mnt, _mock_active, mock_busy):
        blocker = BusyProcess(pid=99, comm="nautilus", label="Files (nautilus)")
        mock_status.return_value = mock.MagicMock(state=DriveState.MOUNTED)
        call_count = 0

        def _busy(_mnt):
            nonlocal call_count
            call_count += 1
            if call_count == 1:
                # Cancelling a different drive should NOT cancel self.cfg
                request_cancel("other-drive")
            elif call_count == 2:
                request_cancel(self.cfg.id)
            return [blocker]

        mock_busy.side_effect = _busy
        try:
            res = power_off(self.cfg, wait_if_busy=True, timeout_sec=5)
            self.assertFalse(res.ok)
            self.assertEqual(res.code, "cancelled")
            self.assertGreaterEqual(call_count, 2)
        finally:
            clear_cancel("other-drive")
            clear_cancel(self.cfg.id)

    @mock.patch("uzidrive.controller.get_passphrase", return_value=None)
    @mock.patch("uzidrive.controller.resolve_crypto_device", return_value="/dev/sdc2")
    @mock.patch("uzidrive.controller.os.path.exists", return_value=False)
    @mock.patch("uzidrive.controller.get_status")
    def test_power_on_missing_keyring_passphrase(self, mock_status, *_):
        mock_status.return_value = mock.MagicMock(
            state=DriveState.LOCKED, port_disabled=False, disk_device="/dev/sdc"
        )
        res = power_on(self.cfg, auto_unlock=True, prompt_gui=False)
        self.assertFalse(res.ok)
        self.assertEqual(res.code, "no_passphrase")


if __name__ == "__main__":
    unittest.main()

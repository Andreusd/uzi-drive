"""Tests for UziDrive FastAPI server and path-jailed file explorer operations."""

from __future__ import annotations

import io
import unittest
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import mock

from fastapi.testclient import TestClient

from uzidrive.config import AppConfig, DriveConfig
from uzidrive.server import create_app


class TestServerAPI(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.drive_root = Path(self.tmp.name) / "FakeDrive"
        self.drive_root.mkdir()
        (self.drive_root / "Movies").mkdir()
        (self.drive_root / "Movies" / "notes.txt").write_text("hello uzidrive", encoding="utf-8")
        (self.drive_root / "$RECYCLE.BIN").mkdir()

        self.cfg = AppConfig(
            drives=[
                DriveConfig(
                    id="demo",
                    name="Demo HDD",
                    mountpoint=str(self.drive_root),
                    notifications=False,
                )
            ]
        )
        self.app = create_app(enable_tray=False)
        self.client = TestClient(self.app)

    def tearDown(self):
        self.tmp.cleanup()

    def _patch_env(self, mounted: bool = True):
        mnt_val = str(self.drive_root) if mounted else None
        return mock.patch.multiple(
            "uzidrive.server",
            load_app_config=mock.MagicMock(return_value=self.cfg),
        ), mock.patch(
            "uzidrive.files.find_active_mountpoint",
            return_value=mnt_val,
        )

    def test_info_and_list_files_hides_system_folders(self):
        p_srv, p_mnt = self._patch_env(mounted=True)
        with p_srv, p_mnt:
            r_info = self.client.get("/api/info")
            self.assertEqual(r_info.status_code, 200)
            self.assertEqual(r_info.json()["name"], "UziDrive")

            r_list = self.client.get("/api/drives/demo/files")
            self.assertEqual(r_list.status_code, 200)
            names = [e["name"] for e in r_list.json()["entries"]]
            self.assertIn("Movies", names)
            self.assertNotIn("$RECYCLE.BIN", names)

            r_hidden = self.client.get("/api/drives/demo/files?show_hidden=true")
            names_hidden = [e["name"] for e in r_hidden.json()["entries"]]
            self.assertIn("$RECYCLE.BIN", names_hidden)

    def test_blocks_path_traversal(self):
        p_srv, p_mnt = self._patch_env(mounted=True)
        with p_srv, p_mnt:
            r = self.client.get("/api/drives/demo/files?path=../../etc")
            self.assertEqual(r.status_code, 403)

            r_dl = self.client.get("/api/drives/demo/download?path=../etc/passwd")
            self.assertEqual(r_dl.status_code, 403)

    def test_unmounted_drive_returns_409(self):
        p_srv, p_mnt = self._patch_env(mounted=False)
        with p_srv, p_mnt:
            r = self.client.get("/api/drives/demo/files")
            self.assertEqual(r.status_code, 409)

    def test_full_crud_upload_search_stream_and_zip(self):
        p_srv, p_mnt = self._patch_env(mounted=True)
        with p_srv, p_mnt:
            # 1. Create folder
            r = self.client.post("/api/drives/demo/mkdir", json={"path": "", "name": "Uploads"})
            self.assertEqual(r.status_code, 200)
            self.assertTrue((self.drive_root / "Uploads").is_dir())

            # 2. Upload file
            r = self.client.post(
                "/api/drives/demo/upload",
                data={"path": "Uploads", "overwrite": "false"},
                files=[("files", ("sample.txt", b"file-body-123", "text/plain"))],
            )
            self.assertEqual(r.status_code, 200)
            self.assertEqual(r.json()["count"], 1)

            # 3. Search recursively
            r = self.client.get("/api/drives/demo/search?q=sample")
            self.assertEqual(r.status_code, 200)
            self.assertEqual(r.json()["total"], 1)
            self.assertEqual(r.json()["entries"][0]["path"], "Uploads/sample.txt")

            # 4. Stream inline
            r = self.client.get("/api/drives/demo/stream?path=Uploads/sample.txt")
            self.assertEqual(r.status_code, 200)
            self.assertEqual(r.content, b"file-body-123")

            # 5. Download folder as ZIP
            r = self.client.get("/api/drives/demo/download?path=Uploads")
            self.assertEqual(r.status_code, 200)
            self.assertEqual(r.headers["content-type"], "application/zip")
            with zipfile.ZipFile(io.BytesIO(r.content)) as zf:
                self.assertIn("Uploads/sample.txt", zf.namelist())

            # 6. Rename file
            r = self.client.post(
                "/api/drives/demo/rename",
                json={"path": "Uploads/sample.txt", "new_name": "renamed.txt"},
            )
            self.assertEqual(r.status_code, 200)
            self.assertTrue((self.drive_root / "Uploads" / "renamed.txt").exists())

            # 7. Delete folder
            r = self.client.post("/api/drives/demo/delete", json={"path": "Uploads"})
            self.assertEqual(r.status_code, 200)
            self.assertFalse((self.drive_root / "Uploads").exists())


if __name__ == "__main__":
    unittest.main()

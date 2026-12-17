"""FastAPI web server + REST API + File Explorer + integrated GNOME tray for UziDrive."""

from __future__ import annotations

import logging
import os
import socket
import threading
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Optional
from urllib.parse import quote

from fastapi import FastAPI, File, Form, HTTPException, Query, UploadFile
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse, StreamingResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel

from . import __version__
from .config import AppConfig, DriveConfig, load_app_config, resolve_drive
from .controller import (
    DriveState,
    get_status,
    power_off,
    power_on,
    request_cancel,
)
from .files import (
    FileAccessError,
    build_zip_tempfile,
    create_folder,
    delete_path,
    get_mounted_root,
    list_directory,
    rename_or_move,
    resolve_jailed_path,
    resolve_upload_destination,
    search_files,
    stream_file_and_cleanup,
    to_relative_posix,
    _build_entry,
)

logger = logging.getLogger("uzidrive.server")

PROJECT_ROOT = Path(__file__).resolve().parent.parent
CLIENT_DIST = PROJECT_ROOT / "client" / "dist"

# Per-drive locks to prevent concurrent web power operations on the same drive
_DRIVE_LOCKS: dict[str, threading.Lock] = {}
_DRIVE_LOCKS_GUARD = threading.Lock()


def _get_drive_lock(drive_id: str) -> threading.Lock:
    with _DRIVE_LOCKS_GUARD:
        lock = _DRIVE_LOCKS.get(drive_id)
        if lock is None:
            lock = threading.Lock()
            _DRIVE_LOCKS[drive_id] = lock
        return lock


def get_lan_ip() -> str:
    """Best-effort local LAN IPv4 address for display in the web UI."""
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.settimeout(0.5)
        sock.connect(("192.0.2.1", 80))
        ip = sock.getsockname()[0]
        sock.close()
        return ip
    except OSError:
        return "127.0.0.1"


def _resolve_or_404(drive_id: str) -> tuple[AppConfig, DriveConfig]:
    app_cfg = load_app_config()
    try:
        return app_cfg, resolve_drive(app_cfg, drive_id)
    except ValueError as exc:
        raise HTTPException(status_code=404, detail=str(exc)) from exc


def _notify_tray() -> None:
    try:
        from .tray import notify_tray_refresh

        notify_tray_refresh()
    except Exception:
        pass


def _handle_file_error(exc: FileAccessError) -> HTTPException:
    return HTTPException(status_code=exc.status_code, detail=exc.detail)


class MkdirPayload(BaseModel):
    path: str = ""
    name: str


class RenamePayload(BaseModel):
    path: str
    new_name: Optional[str] = None
    dest_dir: Optional[str] = None


class DeletePayload(BaseModel):
    path: str


def create_app(enable_tray: bool = False) -> FastAPI:
    @asynccontextmanager
    async def lifespan(_app: FastAPI):
        if enable_tray:
            try:
                from .tray import start_tray_in_background

                start_tray_in_background()
            except Exception as exc:
                logger.warning("Could not start tray indicator: %s", exc)
        yield

    app = FastAPI(title="UziDrive API", version=__version__, lifespan=lifespan)

    app.add_middleware(
        CORSMiddleware,
        allow_origins=["*"],
        allow_credentials=False,
        allow_methods=["*"],
        allow_headers=["*"],
    )

    @app.get("/api/info")
    def api_info():
        cfg = load_app_config()
        ip = get_lan_ip()
        return {
            "name": "UziDrive",
            "version": __version__,
            "hostname": socket.gethostname(),
            "lan_ip": ip,
            "port": cfg.web_port,
            "lan_url": f"http://{ip}:{cfg.web_port}",
            "drive_count": len(cfg.drives),
        }

    # --- Drive Power & Status Endpoints ---

    @app.get("/api/drives")
    def api_list_drives():
        cfg = load_app_config()
        statuses = [get_status(d, include_keyring=True).to_dict() for d in cfg.drives]
        return {"drives": statuses}

    @app.get("/api/drives/{drive_id}")
    def api_get_drive(drive_id: str):
        _, drv = _resolve_or_404(drive_id)
        return get_status(drv, include_keyring=True).to_dict()

    @app.post("/api/drives/{drive_id}/on")
    def api_drive_on(drive_id: str, wait: bool = Query(False)):
        _, drv = _resolve_or_404(drive_id)
        lock = _get_drive_lock(drv.id)

        if wait:
            with lock:
                res = power_on(drv, auto_unlock=True, prompt_gui=False)
                _notify_tray()
                return res.to_dict()

        if not lock.acquire(blocking=False):
            return {
                "ok": True,
                "code": "in_progress",
                "drive_id": drv.id,
                "message": f"An operation is already running on {drv.name}.",
                "status": get_status(drv).to_dict(),
            }

        def _worker():
            try:
                _notify_tray()
                power_on(drv, auto_unlock=True, prompt_gui=False)
            except Exception:
                logger.exception("Web power_on failed for %s", drv.id)
            finally:
                lock.release()
                _notify_tray()

        threading.Thread(target=_worker, name=f"WebOn-{drv.id}", daemon=True).start()
        return {
            "ok": True,
            "code": "started",
            "drive_id": drv.id,
            "message": f"Turning ON {drv.name}...",
            "status": get_status(drv).to_dict(),
        }

    @app.post("/api/drives/{drive_id}/off")
    def api_drive_off(drive_id: str, wait: bool = Query(False), no_wait: bool = Query(False)):
        _, drv = _resolve_or_404(drive_id)
        lock = _get_drive_lock(drv.id)

        if wait or no_wait:
            with lock:
                res = power_off(drv, wait_if_busy=not no_wait)
                _notify_tray()
                return res.to_dict()

        if not lock.acquire(blocking=False):
            return {
                "ok": True,
                "code": "in_progress",
                "drive_id": drv.id,
                "message": f"An operation is already running on {drv.name}.",
                "status": get_status(drv).to_dict(),
            }

        def _worker():
            try:
                _notify_tray()
                power_off(drv, wait_if_busy=True)
            except Exception:
                logger.exception("Web power_off failed for %s", drv.id)
            finally:
                lock.release()
                _notify_tray()

        threading.Thread(target=_worker, name=f"WebOff-{drv.id}", daemon=True).start()
        return {
            "ok": True,
            "code": "started",
            "drive_id": drv.id,
            "message": f"Powering OFF {drv.name}...",
            "status": get_status(drv).to_dict(),
        }

    @app.post("/api/drives/{drive_id}/cancel")
    def api_drive_cancel(drive_id: str):
        _, drv = _resolve_or_404(drive_id)
        request_cancel(drv.id)
        _notify_tray()
        return {
            "ok": True,
            "code": "cancel_requested",
            "drive_id": drv.id,
            "message": f"Cancelled waiting power-off for {drv.name}.",
        }

    # --- File Explorer Endpoints ---

    @app.get("/api/drives/{drive_id}/files")
    def api_list_files(
        drive_id: str,
        path: str = Query(""),
        show_hidden: bool = Query(False),
        sort_by: str = Query("name"),
        sort_dir: str = Query("asc"),
    ):
        _, drv = _resolve_or_404(drive_id)
        try:
            return list_directory(drv, rel_path=path, show_hidden=show_hidden, sort_by=sort_by, sort_dir=sort_dir)
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

    @app.get("/api/drives/{drive_id}/search")
    def api_search_files(
        drive_id: str,
        q: str = Query(..., min_length=1),
        path: str = Query(""),
        show_hidden: bool = Query(False),
    ):
        _, drv = _resolve_or_404(drive_id)
        try:
            return search_files(drv, query=q, rel_path=path, show_hidden=show_hidden)
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

    @app.get("/api/drives/{drive_id}/download")
    def api_download_file(drive_id: str, path: str = Query(...)):
        _, drv = _resolve_or_404(drive_id)
        try:
            root = get_mounted_root(drv)
            target = resolve_jailed_path(root, path, must_exist=True)
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

        if target.is_dir():
            try:
                tmp_zip, zip_name = build_zip_tempfile(drv, path, root_override=root)
            except FileAccessError as exc:
                raise _handle_file_error(exc) from exc
            headers = {
                "Content-Disposition": f"attachment; filename*=UTF-8''{quote(zip_name)}",
                "Content-Length": str(tmp_zip.stat().st_size),
            }
            return StreamingResponse(
                stream_file_and_cleanup(tmp_zip),
                media_type="application/zip",
                headers=headers,
            )

        return FileResponse(
            path=str(target),
            filename=target.name,
            content_disposition_type="attachment",
        )

    @app.get("/api/drives/{drive_id}/stream")
    def api_stream_file(drive_id: str, path: str = Query(...)):
        """Serve a file inline with HTTP Range support (for HTML5 video/audio/image/PDF/text preview)."""
        _, drv = _resolve_or_404(drive_id)
        try:
            root = get_mounted_root(drv)
            target = resolve_jailed_path(root, path, must_exist=True)
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

        if target.is_dir():
            raise HTTPException(status_code=400, detail="Cannot stream a directory.")

        return FileResponse(
            path=str(target),
            content_disposition_type="inline",
        )

    @app.post("/api/drives/{drive_id}/upload")
    async def api_upload_files(
        drive_id: str,
        path: str = Form(""),
        overwrite: bool = Form(False),
        files: list[UploadFile] = File(...),
    ):
        _, drv = _resolve_or_404(drive_id)
        uploaded = []
        chunk_size = 1024 * 1024  # 1 MB streaming chunks (safe for multi-GB uploads on 8 GB RAM)

        for upload in files:
            fname = upload.filename or "upload.bin"
            try:
                root, dest = resolve_upload_destination(drv, path, fname, overwrite=overwrite)
                with dest.open("wb") as out:
                    while True:
                        chunk = await upload.read(chunk_size)
                        if not chunk:
                            break
                        out.write(chunk)
                uploaded.append(_build_entry(root, dest, dest.stat()).to_dict())
            except FileAccessError as exc:
                raise _handle_file_error(exc) from exc
            except OSError as exc:
                raise HTTPException(status_code=500, detail=f"Upload failed for {fname}: {exc}") from exc
            finally:
                await upload.close()

        return {"ok": True, "uploaded": uploaded, "count": len(uploaded)}

    @app.post("/api/drives/{drive_id}/mkdir")
    def api_mkdir(drive_id: str, payload: MkdirPayload):
        _, drv = _resolve_or_404(drive_id)
        try:
            entry = create_folder(drv, payload.path, payload.name)
            return {"ok": True, "entry": entry.to_dict()}
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

    @app.post("/api/drives/{drive_id}/rename")
    def api_rename(drive_id: str, payload: RenamePayload):
        _, drv = _resolve_or_404(drive_id)
        try:
            entry = rename_or_move(drv, payload.path, new_name=payload.new_name, dest_dir_rel=payload.dest_dir)
            return {"ok": True, "entry": entry.to_dict()}
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

    @app.post("/api/drives/{drive_id}/delete")
    def api_delete(drive_id: str, payload: DeletePayload):
        _, drv = _resolve_or_404(drive_id)
        try:
            res = delete_path(drv, payload.path)
            return {"ok": True, **res}
        except FileAccessError as exc:
            raise _handle_file_error(exc) from exc

    # --- Static Frontend (built Vite SPA in client/dist) ---
    if CLIENT_DIST.is_dir():
        assets_dir = CLIENT_DIST / "assets"
        if assets_dir.is_dir():
            app.mount("/assets", StaticFiles(directory=str(assets_dir)), name="assets")

        @app.get("/{full_path:path}")
        def serve_spa(full_path: str):
            if full_path.startswith("api/"):
                raise HTTPException(status_code=404, detail="Not found")
            candidate = CLIENT_DIST / full_path
            if full_path and candidate.is_file():
                return FileResponse(str(candidate))
            index = CLIENT_DIST / "index.html"
            if index.is_file():
                return FileResponse(str(index))
            raise HTTPException(status_code=404, detail="Frontend not built yet.")

    return app


app = create_app(enable_tray=os.environ.get("UZIDRIVE_ENABLE_TRAY", "1") == "1")


def run_server(host: Optional[str] = None, port: Optional[int] = None, enable_tray: bool = True) -> None:
    import uvicorn

    cfg = load_app_config()
    bind_host = host or cfg.web_host
    bind_port = port or cfg.web_port
    os.environ["UZIDRIVE_ENABLE_TRAY"] = "1" if enable_tray else "0"

    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
    )
    logger.info("Starting UziDrive Web on http://%s:%s (LAN: http://%s:%s)", bind_host, bind_port, get_lan_ip(), bind_port)
    uvicorn.run(
        create_app(enable_tray=enable_tray),
        host=bind_host,
        port=bind_port,
        log_level="info",
    )


if __name__ == "__main__":
    run_server(enable_tray=os.environ.get("UZIDRIVE_ENABLE_TRAY", "1") == "1")

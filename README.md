# UziDrive

Programmatic multi-drive power control, BitLocker auto-unlock (via GNOME Keyring), and a native GNOME system tray indicator for external USB hard drives on Linux.

Built to extend external HDD lifespan by keeping drives safely spun down with their USB ports disabled when not in use — while letting you wake, unlock, mount, and power off **each drive independently** from the **GNOME system tray** or **CLI / automation** without ever unplugging a cable.

## Features
- **Multi-Drive Independent Control:** Manage any number of external USB drives independently — each drive has its own USB port pair, GNOME Keyring entry, busy-wait monitor, and tray controls.
- **Safe Power-Off (`uzidrive off <drive>`):**
  - Detects open handles (Files, VLC, Plex, qBittorrent, etc.), **warns you, and waits** until they close — never yanks a busy drive.
  - Supports cancelling an active wait per drive via the tray menu or `uzidrive cancel <drive>`.
  - Cleanly runs `sync` → unmount (supports both `/etc/fstab` `/mnt/*` mounts and UDisks2 `/run/media/*` mounts without Polkit prompts) → lock BitLocker → `udisksctl power-off` (SCSI head-park & platter spin-down) → disables both the USB 3.0 port and its USB 2.0 companion port.
- **One-Click Power-On (`uzidrive on <drive>`):**
  - Re-enables the drive's USB ports, wakes the autosuspended USB root hub, waits for enumeration, auto-unlocks BitLocker using **GNOME Keyring** over D-Bus (never exposes the password on `argv` or disk), and mounts the filesystem.
- **Web Dashboard & LAN File Explorer (`https://<LAN_IP>:8001`):**
  - Native Rust (`axum` + `tokio` + `rustls`) backend with **HTTPS (TLS 1.3, self-signed ECDSA P-256)**, automatic `http://` → `https://` redirect on the same port, and **6-digit PIN authentication** (256-bit session token + `HttpOnly; Secure` cookie + brute-force rate limiting).
  - React/Vite/Tailwind v4 dark-mode interface matching `UziLibrary`.
  - Live drive cards with storage usage bars, busy-app warnings, **Turn ON**, **Power OFF**, and **Cancel Power-Off** buttons.
  - Full read/write path-jailed File Explorer: browse, recursive search, sort, list/grid toggle, inline media preview (HTML5 video/audio with HTTP Range seek, images, PDF, text), streaming drag-and-drop uploads, single-file & folder-ZIP downloads, new folder, rename, and delete.
- **Native System Tray (`uzidrive.service`):**
  - Pure-Rust D-Bus (`zbus`) StatusNotifierItem + DBusMenu running unified alongside the Web UI in a single native binary (~10 MB RAM, zero Python/GLib/venv dependencies), with **🌐 Open UziDrive Web**, live **🔑 Pairing PIN**, and **♻️ Reset Pairing PIN** right in the tray menu.
  - Zero disk I/O during status polling (never wakes sleeping drives).
  - Visual states: OFF (muted), ON & Mounted (green), Locked (amber), Waiting/Transitioning (blue), Stale/Error (red).

## Quick Setup

1. Run the one-time installer:
   ```bash
   ~/Documents/Projects/UziDrive/uzi-drive/scripts/install.sh
   ```
2. Edit `~/.config/uzidrive/config.json` with your drive(s) (`disk_by_id`, `crypto_uuid`, `mapper_name`, `mountpoint`, `usb3_port`, `usb2_port`).
3. Save your BitLocker passphrase in GNOME Keyring (once per drive, or `--all` if shared):
   ```bash
   uzidrive set-password <drive>
   # or for all drives sharing the same passphrase:
   uzidrive set-password --all
   ```

## CLI Usage
```bash
uzidrive list                   # List configured drives
uzidrive status                 # Show status for all drives
uzidrive status <drive>         # Show status for one drive
uzidrive on <drive>             # Wake USB port, auto-unlock BitLocker, and mount
uzidrive on --all               # Turn ON all configured drives
uzidrive off <drive>            # Warn & wait if busy, then safely power off & disable USB port
uzidrive off <drive> --no-wait  # Return immediately if busy (useful for automation)
uzidrive off --all              # Safely power OFF all drives
uzidrive toggle <drive>         # Toggle a single drive ON/OFF
uzidrive cancel [drive]         # Cancel an in-progress busy wait
uzidrive set-password <drive>   # Save BitLocker password in GNOME Keyring
uzidrive pin                    # Show Web UI HTTPS URL and 6-digit pairing PIN
uzidrive reset-pin              # Rotate pairing PIN and revoke all paired sessions
```

## Configuration (`~/.config/uzidrive/config.json`)
```json
{
  "version": 2,
  "notifications": true,
  "drives": [
    {
      "id": "drive-1",
      "name": "External HDD 1",
      "disk_by_id": "/dev/disk/by-id/usb-YOUR_DRIVE_1-0:0",
      "crypto_part_suffix": "-part2",
      "crypto_uuid": "00000000-0000-0000-0000-000000000000",
      "mapper_name": "YOUR_MAPPER_1",
      "mountpoint": "/mnt/External1",
      "usb3_port": "2-0:1.0/usb2-port1",
      "usb2_port": "1-0:1.0/usb1-port3",
      "root_hub_bus": "002"
    }
  ]
}
```
Legacy v1 single-drive configs are automatically migrated in memory.

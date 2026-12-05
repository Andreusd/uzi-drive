# UziDrive

Programmatic power control, BitLocker auto-unlock (via GNOME Keyring), and a native GNOME system tray indicator for external USB hard drives on Linux.

Built to extend external HDD lifespan by keeping the drive safely spun down and its USB port disabled when not in use — while letting you wake, unlock, mount, and power it off seamlessly from the **couch (GNOME tray / wireless keyboard)** or from your **phone (Telegram / Agent Skill)** without ever unplugging the cable.

## Features
- **Safe Power-Off (`uzidrive off`)**:
  - Detects processes holding `/mnt/Expansion` open (Files, VLC, Plex, qBittorrent, etc.), **warns you, and waits** until they close — never yanks a busy drive.
  - Supports cancelling an active wait via the tray menu or `uzidrive cancel`.
  - Cleanly runs `sync` → unmount → lock BitLocker → `udisksctl power-off` (SCSI head-park & platter spin-down) → disables both the USB 3.0 port and its USB 2.0 companion port.
- **One-Click Power-On (`uzidrive on`)**:
  - Re-enables the USB ports, wakes the autosuspended USB 3.0 root hub, waits for enumeration, auto-unlocks BitLocker using **GNOME Keyring** over D-Bus (never exposes the password on `argv` or disk), and mounts `/mnt/Expansion`.
- **Native System Tray (`uzidrive.service`)**:
  - Lightweight Python `StatusNotifierItem` + `DBusMenu` tray icon matching UziClaw, UziLibrary, and Plex Stream Monitor.
  - Zero disk I/O during status polling (never wakes a sleeping drive).
  - Visual states: OFF (muted), ON & Mounted (green), Locked (amber), Waiting/Transitioning (blue), Stale/Error (red).

## Quick Setup

Run the one-time installer:
```bash
~/Documents/Projects/UziDrive/scripts/install.sh
```

Then save your BitLocker passphrase in GNOME Keyring (once):
```bash
uzidrive set-password
```
*(Or click the UziDrive tray icon → **Save BitLocker Password to Keyring**.)*

## CLI Usage
```bash
uzidrive status        # Check current state, free space, and busy apps
uzidrive on            # Wake USB port, auto-unlock BitLocker, and mount
uzidrive off           # Warn & wait if busy, then safely power off & disable USB port
uzidrive off --no-wait # Return immediately if busy (useful for automation)
uzidrive toggle        # Toggle ON/OFF
uzidrive cancel        # Cancel an in-progress busy wait
uzidrive set-password  # Save BitLocker password in GNOME Keyring
```

## Configuration
Auto-created at `~/.config/uzidrive/config.json`.

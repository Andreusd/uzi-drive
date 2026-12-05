#!/bin/bash
# One-time setup script for UziDrive.
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_USER="${SUDO_USER:-$USER}"

echo "=== 1. Generating tray icons ==="
/usr/bin/python3 "${PROJECT_ROOT}/icons/generate_icons.py"

echo "=== 2. Installing CLI to ~/.local/bin/uzidrive ==="
mkdir -p "$HOME/.local/bin"
chmod +x "${PROJECT_ROOT}/scripts/uzidrive"
ln -sf "${PROJECT_ROOT}/scripts/uzidrive" "$HOME/.local/bin/uzidrive"

echo "=== 3. Installing locked-down root USB port helper ==="
sudo install -o root -g root -m 0755 \
  "${PROJECT_ROOT}/scripts/uzidrive-usb-port" \
  /usr/local/sbin/uzidrive-usb-port

echo "=== 4. Installing passwordless sudoers rule for uzidrive-usb-port ==="
TMP_SUDOERS="$(mktemp)"
trap 'rm -f "$TMP_SUDOERS"' EXIT
cat > "$TMP_SUDOERS" <<EOF
# Allow ${TARGET_USER} to toggle the UziDrive USB port helper without a password
${TARGET_USER} ALL=(root) NOPASSWD: /usr/local/sbin/uzidrive-usb-port
EOF
sudo visudo -cf "$TMP_SUDOERS"
sudo install -o root -g root -m 0440 "$TMP_SUDOERS" /etc/sudoers.d/uzidrive

echo "=== 5. Cleaning any stale mount if configured & present ==="
CFG_FILE="$HOME/.config/uzidrive/config.json"
if [[ -f "$CFG_FILE" ]]; then
  MAPPER_NAME="$(/usr/bin/python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("mapper_name",""))' "$CFG_FILE" 2>/dev/null || true)"
  MOUNTPOINT="$(/usr/bin/python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("mountpoint",""))' "$CFG_FILE" 2>/dev/null || true)"
  if [[ -n "$MAPPER_NAME" && -n "$MOUNTPOINT" && -e "/dev/mapper/$MAPPER_NAME" ]]; then
    DM_DEV="$(basename "$(readlink -f "/dev/mapper/$MAPPER_NAME")")"
    for slave in /sys/block/"$DM_DEV"/slaves/*; do
      if [[ -L "$slave" && ! -e "$slave" ]]; then
        echo "Detected stale dm-crypt mapping ($DM_DEV -> missing $(basename "$slave")); cleaning up..."
        sudo /usr/local/sbin/uzidrive-usb-port cleanup-stale "$MOUNTPOINT" "$MAPPER_NAME"
        break
      fi
    done
  fi
fi

echo "=== 6. Installing and starting uzidrive.service (user tray) ==="
mkdir -p "$HOME/.config/systemd/user"
cp "${PROJECT_ROOT}/uzidrive.service" "$HOME/.config/systemd/user/uzidrive.service"
systemctl --user daemon-reload
systemctl --user enable --now uzidrive.service

echo ""
echo "=== UziDrive installation complete! ==="
echo "Next step (if BitLocker password isn't saved in GNOME Keyring yet):"
echo "  uzidrive set-password"
echo "  (or click the UziDrive tray icon -> 'Save BitLocker Password to Keyring')"

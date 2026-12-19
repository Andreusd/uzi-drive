#!/bin/bash
# One-time setup / upgrade script for UziDrive (Rust).
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_USER="${SUDO_USER:-$USER}"

echo "=== 1. Checking tray icons ==="
if [[ ! -f "${PROJECT_ROOT}/icons/uzidrive-on.png" ]] && command -v python3 >/dev/null 2>&1; then
  /usr/bin/python3 "${PROJECT_ROOT}/icons/generate_icons.py"
fi

echo "=== 1b. Building UziDrive Rust release binary ==="
(cd "${PROJECT_ROOT}" && cargo build --release)

if command -v npm >/dev/null 2>&1 && [[ -f "${PROJECT_ROOT}/client/package.json" ]]; then
  echo "=== 1c. Building Web UI frontend ==="
  (cd "${PROJECT_ROOT}/client" && npm install --no-audit --no-fund && npm run build)
fi

echo "=== 2. Installing CLI binary to ~/.local/bin/uzidrive ==="
mkdir -p "$HOME/.local/bin"
install -m 0755 "${PROJECT_ROOT}/target/release/uzidrive" "$HOME/.local/bin/uzidrive"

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

echo "=== 5. Installing and restarting uzidrive.service (user web + tray) ==="
mkdir -p "$HOME/.config/systemd/user"
cp "${PROJECT_ROOT}/uzidrive.service" "$HOME/.config/systemd/user/uzidrive.service"
systemctl --user daemon-reload
systemctl --user enable --now uzidrive.service
systemctl --user restart uzidrive.service

echo ""
echo "=== UziDrive installation complete! ==="
echo "Next step (if BitLocker password isn't saved in GNOME Keyring yet):"
echo "  uzidrive set-password"
echo "  (or click the UziDrive tray icon -> 'Save BitLocker Password to Keyring')"

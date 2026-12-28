#!/bin/bash
# One-time setup / upgrade script for UziDrive (Rust).
# Supports: --fast (uses cargo --profile fast and skips npm build if dist exists), --skip-sudo
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_USER="${SUDO_USER:-$USER}"
SKIP_SUDO="${UZIDRIVE_SKIP_SUDO:-0}"
BUILD_PROFILE="release"
FAST_MODE=0

for arg in "$@"; do
  case "$arg" in
    --fast)
      BUILD_PROFILE="fast"
      FAST_MODE=1
      ;;
    --skip-sudo)
      SKIP_SUDO=1
      ;;
    *)
      echo "Unknown option: $arg (supported: --fast, --skip-sudo)" >&2
      exit 1
      ;;
  esac
done

DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/uzidrive"
WEB_DIR="${DATA_DIR}/web"
ICONS_DIR="${DATA_DIR}/icons"

echo "=== 1. Checking tray icons ==="
if [[ ! -f "${PROJECT_ROOT}/icons/uzidrive-on.png" ]] && command -v python3 >/dev/null 2>&1; then
  /usr/bin/python3 "${PROJECT_ROOT}/icons/generate_icons.py"
fi

echo "=== 1b. Building UziDrive Rust binary (${BUILD_PROFILE}) ==="
if [[ "$BUILD_PROFILE" == "fast" ]]; then
  (cd "${PROJECT_ROOT}" && cargo build --profile fast)
else
  (cd "${PROJECT_ROOT}" && cargo build --release)
fi

if [[ "$FAST_MODE" == "1" && -d "${PROJECT_ROOT}/client/dist" ]]; then
  echo "=== 1c. Skipping Web UI npm build (--fast and client/dist exists) ==="
elif command -v npm >/dev/null 2>&1 && [[ -f "${PROJECT_ROOT}/client/package.json" ]]; then
  echo "=== 1c. Building Web UI frontend ==="
  (cd "${PROJECT_ROOT}/client" && npm install --no-audit --no-fund && npm run build)
fi

echo "=== 2. Installing CLI binary to ~/.local/bin/uzidrive ==="
mkdir -p "$HOME/.local/bin"
install -m 0755 "${PROJECT_ROOT}/target/${BUILD_PROFILE}/uzidrive" "$HOME/.local/bin/uzidrive"

echo "=== 2b. Installing XDG runtime assets to ${DATA_DIR} ==="
mkdir -p "${ICONS_DIR}" "${WEB_DIR}"
cp -f "${PROJECT_ROOT}/icons/"*.png "${ICONS_DIR}/"
if [[ -d "${PROJECT_ROOT}/client/dist" ]]; then
  rm -rf "${WEB_DIR}"
  mkdir -p "${WEB_DIR}"
  cp -a "${PROJECT_ROOT}/client/dist/." "${WEB_DIR}/"
fi

if [[ "$SKIP_SUDO" != "1" ]]; then
  NEED_HELPER=0
  if [[ ! -f /usr/local/sbin/uzidrive-usb-port ]] || ! cmp -s "${PROJECT_ROOT}/scripts/uzidrive-usb-port" /usr/local/sbin/uzidrive-usb-port; then
    NEED_HELPER=1
  fi
  if [[ "$NEED_HELPER" == "1" ]]; then
    echo "=== 3. Installing locked-down root USB port helper ==="
    sudo install -o root -g root -m 0755 \
      "${PROJECT_ROOT}/scripts/uzidrive-usb-port" \
      /usr/local/sbin/uzidrive-usb-port
  else
    echo "=== 3. Root USB port helper already up-to-date ==="
  fi

  if [[ ! -e /etc/sudoers.d/uzidrive ]] && ! sudo -n test -f /etc/sudoers.d/uzidrive 2>/dev/null; then
    echo "=== 4. Installing passwordless sudoers rule for uzidrive-usb-port ==="
    TMP_SUDOERS="$(mktemp)"
    trap 'rm -f "$TMP_SUDOERS"' EXIT
    cat > "$TMP_SUDOERS" <<EOF
# Allow ${TARGET_USER} to toggle the UziDrive USB port helper without a password
${TARGET_USER} ALL=(root) NOPASSWD: /usr/local/sbin/uzidrive-usb-port
EOF
    sudo visudo -cf "$TMP_SUDOERS"
    sudo install -o root -g root -m 0440 "$TMP_SUDOERS" /etc/sudoers.d/uzidrive
  else
    echo "=== 4. Sudoers rule already present ==="
  fi
else
  echo "=== 3-4. Skipping root helper & sudoers (--skip-sudo / UZIDRIVE_SKIP_SUDO=1) ==="
fi

echo "=== 5. Installing and restarting uzidrive.service (user web + tray) ==="
mkdir -p "$HOME/.config/systemd/user"
cp "${PROJECT_ROOT}/uzidrive.service" "$HOME/.config/systemd/user/uzidrive.service"
systemctl --user daemon-reload
systemctl --user enable --now uzidrive.service
systemctl --user restart uzidrive.service

echo ""
echo "=== UziDrive installation complete! ==="
echo "Data dir: ${DATA_DIR} (web + icons)"
echo "Next step (if BitLocker password isn't saved in GNOME Keyring yet):"
echo "  uzidrive set-password"
echo "  (or click the UziDrive tray icon -> 'Save BitLocker Password to Keyring')"

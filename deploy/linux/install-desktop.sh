#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$HOME/Desktop")"
APP_DIR="$HOME/.local/share/applications"

mkdir -p "$APP_DIR" "$DESKTOP_DIR"

sed "s|<POCKETDESK_DIR>|$PROJECT_DIR|g" "$SCRIPT_DIR/pocketdesk.desktop" > "$APP_DIR/pocketdesk.desktop"
cp "$APP_DIR/pocketdesk.desktop" "$DESKTOP_DIR/pocketdesk.desktop"

chmod +x "$PROJECT_DIR/pocketdesk_gui.py" "$PROJECT_DIR/launch-pocketdesk.sh" "$PROJECT_DIR/stop-pocketdesk.sh"
chmod +x "$APP_DIR/pocketdesk.desktop" "$DESKTOP_DIR/pocketdesk.desktop"

if command -v gio >/dev/null 2>&1; then
  gio set "$DESKTOP_DIR/pocketdesk.desktop" metadata::trusted true 2>/dev/null || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APP_DIR" 2>/dev/null || true
fi

echo "Installed PocketDesk desktop shortcut to: $DESKTOP_DIR/pocketdesk.desktop"

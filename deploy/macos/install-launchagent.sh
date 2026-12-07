#!/usr/bin/env bash
set -euo pipefail

# PocketDesk macOS LaunchAgent installer
# Installs the built binary + PWA client into /usr/local and registers a user-session LaunchAgent.

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_SRC="$REPO_DIR/target/release/pd-agent"
DIST_SRC="$REPO_DIR/client/dist"
PLIST_DEST="$HOME/Library/LaunchAgents/com.pocketdesk.agent.plist"

if [[ ! -f "$BIN_SRC" ]]; then
  echo "Building release binary..."
  (cd "$REPO_DIR" && cargo build --release -p pd-agent)
fi

if [[ ! -d "$DIST_SRC" ]]; then
  echo "Building PWA client..."
  (cd "$REPO_DIR/client" && npm install && npm run build)
fi

sudo mkdir -p /usr/local/bin /usr/local/share/pocketdesk
sudo cp "$BIN_SRC" /usr/local/bin/pocketdesk-agent
sudo chmod +x /usr/local/bin/pocketdesk-agent
sudo rm -rf /usr/local/share/pocketdesk/client-dist
sudo cp -R "$DIST_SRC" /usr/local/share/pocketdesk/client-dist

mkdir -p "$HOME/Library/LaunchAgents"
cp "$REPO_DIR/deploy/macos/com.pocketdesk.agent.plist" "$PLIST_DEST"

launchctl unload "$PLIST_DEST" 2>/dev/null || true
launchctl load -w "$PLIST_DEST"

echo "PocketDesk LaunchAgent installed and started."
echo "Grant Screen Recording + Accessibility permissions to /usr/local/bin/pocketdesk-agent in System Settings -> Privacy & Security."
echo "To pair a phone now, run: pocketdesk-agent pair"

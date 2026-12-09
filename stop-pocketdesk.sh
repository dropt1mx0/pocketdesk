#!/usr/bin/env bash
set -u

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "=== PocketDesk // Остановка всех процессов ==="

# 1. Останавливаем user-сервис systemd (останавливает pocketdesk-agent, GStreamer и cloudflared в его cgroup)
systemctl --user stop pocketdesk-agent 2>/dev/null || true

# 2. Страховка: завершаем возможные ручные/осиротевшие процессы проекта
pkill -TERM -f '/usr/local/bin/pocketdesk-agent' 2>/dev/null || true
pkill -TERM -f "$PROJECT_DIR/target/.*/pd-agent" 2>/dev/null || true
pkill -TERM -f 'cloudflared tunnel --url https://127\.0\.0\.1:8443' 2>/dev/null || true
pkill -TERM -f 'h264parse config-interval=-1.*appsink name=sink' 2>/dev/null || true

for _ in $(seq 1 10); do
  if ! pgrep -f "(/usr/local/bin/pocketdesk-agent|$PROJECT_DIR/target/.*/pd-agent|cloudflared tunnel --url https://127\.0\.0\.1:8443|h264parse config-interval=-1.*appsink name=sink)" >/dev/null 2>&1; then
    break
  fi
  sleep 0.3
done

# Добиваем при необходимости только точные процессы проекта
pkill -KILL -f '/usr/local/bin/pocketdesk-agent' 2>/dev/null || true
pkill -KILL -f "$PROJECT_DIR/target/.*/pd-agent" 2>/dev/null || true
pkill -KILL -f 'cloudflared tunnel --url https://127\.0\.0\.1:8443' 2>/dev/null || true
pkill -KILL -f 'h264parse config-interval=-1.*appsink name=sink' 2>/dev/null || true

ICON_PATH="$PROJECT_DIR/deploy/linux/pocketdesk-stop-icon.png"

if ss -tln 2>/dev/null | grep -q ':8443 '; then
  MSG="Не удалось полностью освободить порт 8443."
  echo "[!] $MSG"
  command -v notify-send >/dev/null 2>&1 && notify-send -u critical -i "$ICON_PATH" "PocketDesk: предупреждение" "$MSG" || true
  exit 1
else
  MSG="Агент, захват экрана (GStreamer) и Cloudflare-туннель остановлены."
  echo "[OK] $MSG"
  command -v notify-send >/dev/null 2>&1 && notify-send -i "$ICON_PATH" "PocketDesk остановлен" "$MSG" || true
fi

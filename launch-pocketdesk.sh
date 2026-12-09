#!/usr/bin/env bash
set -u

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
AGENT_BIN="$PROJECT_DIR/target/release/pd-agent"
if [ ! -x "$AGENT_BIN" ]; then
  AGENT_BIN="$(command -v pocketdesk-agent || true)"
fi
STOP_SCRIPT="$PROJECT_DIR/stop-pocketdesk.sh"

echo "=== PocketDesk // Запуск хост-агента (Wayland + Tailscale + Cloudflare) ==="

# 1. Пробрасываем переменные текущей графической сессии в systemd --user,
# чтобы агент захватывал реальный экран Wayland, а не tty-headless заглушку.
systemctl --user import-environment WAYLAND_DISPLAY DISPLAY XDG_SESSION_TYPE XDG_CURRENT_DESKTOP DBUS_SESSION_BUS_ADDRESS 2>/dev/null || true
if command -v dbus-update-activation-environment >/dev/null 2>&1; then
  dbus-update-activation-environment --systemd WAYLAND_DISPLAY DISPLAY XDG_SESSION_TYPE XDG_CURRENT_DESKTOP 2>/dev/null || true
fi

START_TS="$(date '+%Y-%m-%d %H:%M:%S')"

# 2. Перезапускаем user-сервис тем же способом (Tailscale + Cloudflare Quick Tunnel)
systemctl --user daemon-reload
systemctl --user restart pocketdesk-agent

echo "[*] Агент запущен. Если появилось окно «Предоставить доступ к экрану» (ScreenCast) — нажмите «Поделиться» (Share)."
echo "[*] Ожидание запуска туннеля и порта 8443..."

for _ in $(seq 1 60); do
  if ss -tln 2>/dev/null | grep -q ':8443 '; then
    break
  fi
  sleep 1
done

if ! ss -tln 2>/dev/null | grep -q ':8443 '; then
  echo "[!] Порт 8443 ещё не открыт. Последние строки лога:"
  journalctl --user -u pocketdesk-agent --since "$START_TS" -n 15 --no-pager
  echo ""
  read -r -p "Нажмите Enter чтобы закрыть окно..."
  exit 1
fi

CF_URL="$(journalctl --user -u pocketdesk-agent --since "$START_TS" --no-pager | grep -oE 'https://[a-zA-Z0-9.-]+\.trycloudflare\.com' | tail -n 1 || true)"
TS_IP="$(tailscale ip -4 2>/dev/null || true)"

echo ""
echo "=== PocketDesk активен ==="
if [ -n "$CF_URL" ]; then
  echo "Cloudflare (4G/5G без VPN) : $CF_URL"
fi
if [ -n "$TS_IP" ]; then
  echo "Tailscale  (Wi-Fi / 4G/5G) : https://${TS_IP}:8443"
fi
echo ""

# 3. Выпускаем свежий одноразовый QR-код и Auto-Link (действует 120 сек)
"$AGENT_BIN" pair || true

while true; do
  echo ""
  echo "Управление:"
  echo "  [Enter] — оставить работать в фоне и закрыть это окно"
  echo "  [p]     — выпустить новый QR-код"
  echo "  [s]     — ОСТАНОВИТЬ все процессы PocketDesk (агент, экран, туннель) и закрыть"
  read -r -p "Выбор: " choice
  case "${choice,,}" in
    s|stop|стоп|ы)
      "$STOP_SCRIPT"
      sleep 1
      exit 0
      ;;
    p|pair|з)
      "$AGENT_BIN" pair || true
      ;;
    "")
      exit 0
      ;;
    *)
      echo "Введите Enter, p или s."
      ;;
  esac
done

# Подробная инструкция: как поднять PocketDesk 24/7 и подключиться с телефона откуда угодно (Linux / macOS / Windows)

Эта инструкция описывает, как безопасно превратить ваш ноутбук или домашний ПК в удалённый узел, доступный со смартфона из любой сети (Wi-Fi, 4G/5G), без белого IP и проброса портов на роутере.

---

## Оглавление
1. [Подготовка окружения (Linux / macOS / Windows)](#1-подготовка-окружения)
2. [Быстрый запуск из любой сети за 30 секунд (Cloudflare Quick Tunnel)](#2-быстрый-запуск-через-cloudflare-quick-tunnel)
3. [Постоянный свой домен (Cloudflare Named Tunnel — идеально для «сервера»)](#3-постоянный-свой-домен-cloudflare-named-tunnel)
4. [Автозапуск 24/7 как сервис](#4-автозапуск-247-как-сервис)
   - [Linux (systemd + /dev/uinput)](#linux-systemd)
   - [macOS (LaunchAgent + права доступа)](#macos-launchagent)
   - [Windows (Task Scheduler + Firewall)](#windows-autostart)
5. [Альтернатива: через свой VPS или Tailscale](#5-альтернатива-свой-vps-или-tailscale)
6. [Чек-лист безопасности (и что НЕ должно попасть на GitHub)](#6-безопасность-и-github)

---

## 1. Подготовка окружения

На всех ОС сначала установите:
- **Rust** (`rustup`): https://rustup.rs/
- **Node.js 18+**: https://nodejs.org/
- **cloudflared** (для доступа вне Wi-Fi): https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/

### Linux (Ubuntu / Debian / Arch / Fedora)
```bash
# Ubuntu / Debian пример зависимостей для GStreamer + Wayland/X11:
sudo apt update
sudo apt install -y python3-gi gir1.2-gst-plugins-base-1.0 gir1.2-gstreamer-1.0 \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-ugly gstreamer1.0-pipewire pkg-config
```

### macOS (Apple Silicon и Intel)
```bash
brew install ffmpeg cloudflared
```
> **Важно для macOS:** при первом запуске macOS попросит разрешения **Запись экрана (Screen Recording)** и **Универсальный доступ (Accessibility)** в *Системные настройки → Конфиденциальность и безопасность* для терминала (или для `/usr/local/bin/pocketdesk-agent`). Без них будет виден только рабочий стол без окон или не будут работать клики.

### Windows 10 / 11
Установите `ffmpeg` и `cloudflared` (через PowerShell):
```powershell
winget install Gyan.FFmpeg
winget install Cloudflare.cloudflared
```
Перезапустите терминал, чтобы `ffmpeg` и `cloudflared` появились в `PATH`.

### Сборка клиента и агента (одинаково для всех ОС)
```bash
git clone <URL_ВАШЕГО_РЕПОЗИТОРИЯ> pocketdesk
cd pocketdesk

# 1. Собрать веб-интерфейс (PWA)
cd client
npm install
npm run build
cd ..

# 2. Собрать релизный бинарник хост-агента
cargo build --release -p pd-agent
```

---

## 2. Быстрый запуск через Cloudflare Quick Tunnel

Если у вас нет своего домена, используйте встроенный флаг `--cloudflare` — он сам запустит `cloudflared`, получит временный HTTPS-адрес `https://....trycloudflare.com` (с настоящим SSL-сертификатом без предупреждений браузера!) и вошьёт его в QR-код:

**Linux / macOS:**
```bash
cargo run --release -p pd-agent -- --pair-on-start --cloudflare --port 8443
```
*(На Wayland при первом старте подтвердите системный диалог доступа к экрану и вводу на ноутбуке.)*

**Windows (PowerShell):**
```powershell
.\target\release\pd-agent.exe --pair-on-start --cloudflare --port 8443
```

Дальше просто наведите **обычную камеру телефона** на QR-код в терминале и перейдите по ссылке — приложение само выполнит криптографическое сопряжение (`X25519 + Ed25519 + PIN`) и откроет экран ПК. Работает как по Wi-Fi, так и по мобильному интернету 4G/5G!

> **Ограничение Quick Tunnel:** при каждом перезапуске `--cloudflare` выдаёт новый случайный адрес `*.trycloudflare.com`. Чтобы адрес был постоянным, используйте Named Tunnel (раздел 3).

---

## 3. Постоянный свой домен (Cloudflare Named Tunnel)

Если у вас есть любой домен, подключённый к бесплатному аккаунту Cloudflare (например `example.com`), можно повесить ноутбук/ПК на постоянный адрес вроде `https://desk.example.com`:

1. **Авторизуйтесь в Cloudflare на ПК:**
   ```bash
   cloudflared tunnel login
   ```
2. **Создайте постоянный туннель:**
   ```bash
   cloudflared tunnel create pocketdesk
   ```
   Запомните выданный `TUNNEL_UUID`.
3. **Привяжите поддомен:**
   ```bash
   cloudflared tunnel route dns pocketdesk desk.example.com
   ```
4. **Создайте конфиг `~/.cloudflared/config.yml` (на Windows — `%USERPROFILE%\.cloudflared\config.yml`):**
   ```yaml
   tunnel: <TUNNEL_UUID>
   credentials-file: /home/<USER>/.cloudflared/<TUNNEL_UUID>.json

   ingress:
     - hostname: desk.example.com
       service: https://127.0.0.1:8443
       originRequest:
         noTLSVerify: true
     - service: http_status:404
   ```
5. **Запустите туннель и агент:**
   ```bash
   # В первом окне (или как системный сервис `sudo cloudflared service install`):
   cloudflared tunnel run pocketdesk

   # Во втором окне (указываем свой публичный домен в QR):
   cargo run --release -p pd-agent -- --pair-on-start --public-url https://desk.example.com --port 8443
   ```
Теперь достаточно **один раз** привязать телефон по QR-коду — ссылка `https://desk.example.com` будет работать всегда, даже после перезагрузки ПК и при переключении телефона между Wi-Fi и LTE.

---

## 4. Автозапуск 24/7 как сервис

### Linux (`systemd`)
1. Скопируйте бинарник и клиент:
   ```bash
   sudo cp target/release/pd-agent /usr/local/bin/pocketdesk-agent
   sudo mkdir -p /usr/local/share/pocketdesk
   sudo cp -r client/dist /usr/local/share/pocketdesk/client-dist
   ```
2. *(Рекомендуется для Wayland и экрана блокировки)* Установите udev-правило для `/dev/uinput`:
   ```bash
   sudo cp deploy/systemd/99-pocketdesk-uinput.rules /etc/udev/rules.d/
   sudo udevadm control --reload-rules && sudo udevadm trigger
   sudo usermod -aG input,video,render "$USER"
   ```
   *(Перезайдите в сессию после добавления в группы.)*
3. Установите сервис:
   - Для доступа **до входа в систему** (и с экраном блокировки): отредактируйте `ExecStart` в [deploy/systemd/pocketdesk-agent.service](deploy/systemd/pocketdesk-agent.service), добавив `--client-dist /usr/local/share/pocketdesk/client-dist` (и `--public-url https://desk.example.com`), затем:
     ```bash
     sudo cp deploy/systemd/pocketdesk-agent.service /etc/systemd/system/
     sudo systemctl daemon-reload
     sudo systemctl enable --now pocketdesk-agent
     ```
   - Чтобы выпустить QR-код для нового телефона на работающем сервисе:
     ```bash
     sudo pocketdesk-agent pair --data-dir /var/lib/pocketdesk
     ```

### macOS (`LaunchAgent`)
На macOS агент должен работать в пользовательской графической сессии (`Aqua`), иначе macOS не разрешит захват экрана и ввод:
```bash
chmod +x deploy/macos/install-launchagent.sh
./deploy/macos/install-launchagent.sh
```
Скрипт установит бинарник в `/usr/local/bin/pocketdesk-agent`, клиент в `/usr/local/share/pocketdesk/client-dist` и запустит `~/Library/LaunchAgents/com.pocketdesk.agent.plist`.
- Если используете Named Tunnel, добавьте `--public-url` и `https://desk.example.com` в `ProgramArguments` внутри plist.
- Чтобы выпустить QR-код:
  ```bash
  pocketdesk-agent pair
  ```

### Windows (`Task Scheduler`)
На Windows для захвата рабочего стола (`ffmpeg gdigrab`) и ввода (`SendInput`) агент должен запускаться в интерактивной сессии пользователя (а не в изолированной Session 0):
```powershell
# Запустите PowerShell от имени администратора:
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-autostart.ps1
```
Или сразу с Cloudflare Quick Tunnel / своим доменом:
```powershell
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-autostart.ps1 -Cloudflare
# или
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-autostart.ps1 -PublicUrl "https://desk.example.com"
```
Чтобы выпустить свежий QR-код на запущенном агенте:
```powershell
.\target\release\pd-agent.exe pair
```

---

## 5. Альтернатива: свой VPS или Tailscale

### Вариант А: Tailscale (VPN без настройки портов)
1. Установите Tailscale на ПК и на телефон.
2. Запустите агент на ПК с IP-адресом Tailscale:
   ```bash
   cargo run --release -p pd-agent -- --pair-on-start --public-url https://<TAILSCALE_IP>:8443 --port 8443
   ```
   *(Плюс: WebRTC UDP работает напрямую поверх Tailscale с минимальной задержкой.)*

### Вариант Б: Свой VPS + Nginx/Caddy + обратный SSH-туннель
1. На ПК пробросьте порт 8443 на VPS:
   ```bash
   ssh -N -R 127.0.0.1:8443:127.0.0.1:8443 user@your-vps.com
   ```
2. На VPS в **Caddy** настройте прокси с поддержкой WebSocket и самоподписанного бэкенда:
   ```caddy
   desk.yourdomain.com {
       reverse_proxy https://127.0.0.1:8443 {
           transport http {
               tls_insecure_skip_verify
           }
       }
   }
   ```
3. Запустите агент с `--public-url https://desk.yourdomain.com`.

---

## 6. Безопасность и GitHub

PocketDesk хранит все секреты и ключи **вне папки проекта** (в системном каталоге пользователя):
- **Linux**: `~/.local/share/pocketdesk/` (или `/var/lib/pocketdesk/` для systemd)
- **macOS**: `~/Library/Application Support/pocketdesk/`
- **Windows**: `%LOCALAPPDATA%\PocketDesk\`

Внутри репозитория настроен [.gitignore](../.gitignore), который блокирует попадание на GitHub:
- сборочных артефактов (`target/`, `client/node_modules/`, `client/dist/`)
- любых ключей, сертификатов, зашифрованных хранилищ и логов (`*.enc`, `*.pem`, `*.key`, `audit.jsonl`, `control.sock`, `control.port`, `data/`, `.env*`)

**Перед `git push` всегда проверяйте:**
```bash
git status
```
Убедитесь, что вы случайно не сохранили `--data-dir` внутри репозитория и не положили рядом `.env` или файлы сертификатов.

# Подробный гайд: как превратить ноутбук или ПК в 24/7-сервер PocketDesk (без VPS и белого IP)

Этот гайд по шагам объясняет, как развернуть **PocketDesk** на вашем ноутбуке или домашнем ПК, чтобы управлять им со смартфона из любой сети (**Wi-Fi**, **4G/5G**) — безопасно, с автозапуском после перезагрузки и без аренды VPS.

---

## Оглавление

1. [Какой способ доступа выбрать](#1-какой-способ-доступа-выбрать)
2. [Подготовка и сборка (Linux / macOS / Windows)](#2-подготовка-и-сборка)
3. [Гайд №1 (Рекомендуется): Постоянный 24/7-сервер через Tailscale (без VPS и домена)](#3-постоянный-247-сервер-через-tailscale)
   - [Шаг 1. Установка Tailscale на ПК и телефон](#шаг-1-установка-tailscale-на-пк-и-телефон)
   - [Шаг 2. Установка бинарника, веб-клиента и прав `/dev/uinput`](#шаг-2-установка-бинарника-веб-клиента-и-прав-devuinput)
   - [Шаг 3. Автозапуск на Linux (`systemd --user` для Wayland и `systemd` для X11)](#шаг-3-автозапуск-на-linux)
   - [Шаг 4. Отключение сна и закрытие крышки ноутбука](#шаг-4-отключение-сна-и-закрытие-крышки-ноутбука)
   - [Шаг 5. Первое подключение телефона](#шаг-5-первое-подключение-телефона)
4. [Гайд №2: Быстрый разовый запуск через Cloudflare Quick Tunnel (`--cloudflare`)](#4-быстрый-запуск-через-cloudflare-quick-tunnel)
5. [Гайд №3: Постоянный свой домен через Cloudflare Named Tunnel](#5-постоянный-свой-домен-cloudflare-named-tunnel)
6. [Автозапуск на macOS и Windows](#6-автозапуск-на-macos-и-windows)
7. [Альтернатива: свой VPS + Caddy + обратный SSH-туннель](#7-альтернатива-свой-vps--caddy)
8. [Частые вопросы и диагностика (Troubleshooting)](#8-частые-вопросы-и-диагностика)
9. [Чек-лист безопасности (и что НЕ должно попасть на GitHub)](#9-безопасность-и-github)

---

## 1. Какой способ доступа выбрать

| Способ | Нужен ли VPS | Нужен ли домен | Задержка видео | Когда выбирать |
| :--- | :---: | :---: | :---: | :--- |
| **Tailscale** | Нет | Нет | Минимальная (прямой P2P WebRTC UDP) | **Лучший выбор для личного 24/7-сервера.** Доступен PocketDesk, а заодно SSH и любые локальные сервисы без публикации в интернет |
| **Cloudflare Quick Tunnel** (`--cloudflare`) | Нет | Нет | Средняя (WSS через Cloudflare) | Разовый быстрый доступ «прямо сейчас» — при каждом рестарте выдаётся новый случайный адрес `*.trycloudflare.com` |
| **Cloudflare Named Tunnel** | Нет | Да (своя DNS-зона в Cloudflare) | Средняя (WSS через Cloudflare) | Когда есть свой купленный домен и нужен вход с любого браузера без установки VPN-клиента |
| **Свой VPS + SSH/Caddy** | Да | Да | Зависит от VPS | Когда уже есть собственный VPS и домен |

> **Важно про `*.workers.dev` / `*.pages.dev`:** бесплатные разработческие поддомены Cloudflare **нельзя** напрямую привязать к `cloudflared tunnel route dns` (Cloudflare требует полноценную DNS-зону со своим доменом). Если собственного домена нет — используйте **Tailscale** для постоянного сервера или `--cloudflare` для разовых сессий.

---

## 2. Подготовка и сборка

На всех ОС предварительно установите:
- **Rust** (`rustup`): <https://rustup.rs/>
- **Node.js 18+**: <https://nodejs.org/>

### Системные зависимости

- **Linux (Ubuntu / Debian):**
  ```bash
  sudo apt update
  sudo apt install -y python3-gi gir1.2-gst-plugins-base-1.0 gir1.2-gstreamer-1.0 \
    gstreamer1.0-plugins-good gstreamer1.0-plugins-ugly gstreamer1.0-pipewire pkg-config
  ```
- **macOS (Apple Silicon / Intel):**
  ```bash
  brew install ffmpeg cloudflared
  ```
- **Windows 10 / 11 (PowerShell):**
  ```powershell
  winget install Gyan.FFmpeg
  winget install Cloudflare.cloudflared
  ```

### Клонирование и сборка проекта (одинаково для всех ОС)

```bash
git clone <URL_РЕПОЗИТОРИЯ> pocketdesk
cd pocketdesk

# 1. Сборка веб-интерфейса (PWA)
cd client
npm install
npm run build
cd ..

# 2. Сборка релизного бинарника хост-агента
cargo build --release -p pd-agent
```

---

## 3. Постоянный 24/7-сервер через Tailscale

Этот сценарий позволяет превратить ноутбук на Linux (например, Ubuntu с Wayland или X11) в постоянно доступный узел по защищённому P2P-туннелю — без VPS и без домена.

### Шаг 1. Установка Tailscale на ПК и телефон

1. На ноутбуке установите Tailscale и войдите в аккаунт:
   ```bash
   curl -fsSL https://tailscale.com/install.sh | sh
   sudo tailscale up
   ```
   В терминале появится ссылка — откройте её в браузере и авторизуйтесь (Google / GitHub / Microsoft).
2. Установите приложение **Tailscale** на смартфон (Android / iOS) и войдите в **тот же аккаунт**.
3. Узнайте постоянный IPv4-адрес ноутбука внутри Tailscale:
   ```bash
   tailscale ip -4
   ```
   Запомните этот адрес (например, `100.64.x.y` — далее в командах обозначается как `<TAILSCALE_IP>`).

---

### Шаг 2. Установка бинарника, веб-клиента и прав `/dev/uinput`

1. Скопируйте собранный бинарник и статику PWA в системные каталоги:
   ```bash
   sudo cp target/release/pd-agent /usr/local/bin/pocketdesk-agent
   sudo mkdir -p /usr/local/share/pocketdesk
   sudo rm -rf /usr/local/share/pocketdesk/client-dist
   sudo cp -r client/dist /usr/local/share/pocketdesk/client-dist
   ```
2. Установите udev-правило для `/dev/uinput` (нужно для ввода с клавиатуры/мыши на Wayland и экране блокировки):
   ```bash
   sudo cp deploy/systemd/99-pocketdesk-uinput.rules /etc/udev/rules.d/
   sudo udevadm control --reload-rules && sudo udevadm trigger
   sudo usermod -aG input,video,render "$USER"
   ```
   > **Примечание:** новые группы (`input`, `video`, `render`) применятся после перелогина или перезагрузки. До этого агент на Linux автоматически использует fallback `x11-xtest` (если активен XWayland).

---

### Шаг 3. Автозапуск на Linux

Выберите вариант в зависимости от вашей графической сессии (проверить тип можно через `echo "$XDG_SESSION_TYPE"`):

#### Вариант А: `wayland` (рекомендуется для Ubuntu, Fedora, GNOME/KDE на ноутбуках)

На Wayland системный `systemd`-сервис (от `root`) не имеет доступа к пользовательскому экрану (`WAYLAND_DISPLAY`, PipeWire, `xdg-desktop-portal`). Поэтому используйте **user-сервис**:

1. Скопируйте шаблон [deploy/systemd/pocketdesk-agent.user.service](deploy/systemd/pocketdesk-agent.user.service):
   ```bash
   mkdir -p ~/.config/systemd/user
   cp deploy/systemd/pocketdesk-agent.user.service ~/.config/systemd/user/pocketdesk-agent.service
   ```
2. Подставьте свой `<TAILSCALE_IP>` (из `tailscale ip -4`) в `~/.config/systemd/user/pocketdesk-agent.service`:
   ```bash
   TS_IP="$(tailscale ip -4)"
   sed -i "s/<TAILSCALE_IP>/$TS_IP/g" ~/.config/systemd/user/pocketdesk-agent.service
   ```
3. Включите и запустите сервис:
   ```bash
   systemctl --user daemon-reload
   systemctl --user enable --now pocketdesk-agent
   ```

#### Вариант Б: `x11` или сервер с входом до логина

Если используется X11 и нужен старт до входа пользователя в систему:
1. Отредактируйте `ExecStart` в [deploy/systemd/pocketdesk-agent.service](deploy/systemd/pocketdesk-agent.service), добавив `--client-dist /usr/local/share/pocketdesk/client-dist --public-url https://<TAILSCALE_IP>:8443`.
2. Установите и включите системный юнит:
   ```bash
   sudo cp deploy/systemd/pocketdesk-agent.service /etc/systemd/system/
   sudo systemctl daemon-reload
   sudo systemctl enable --now pocketdesk-agent
   ```

---

### Шаг 4. Отключение сна и закрытие крышки ноутбука

Чтобы ноутбук не засыпал, когда стоит на полке или с закрытой крышкой:

1. Отключите сон при закрытии крышки и простое в GNOME (если используете GNOME/Ubuntu Desktop):
   ```bash
   gsettings set org.gnome.settings-daemon.plugins.power lid-close-ac-action 'nothing'
   gsettings set org.gnome.settings-daemon.plugins.power lid-close-battery-action 'nothing'
   gsettings set org.gnome.settings-daemon.plugins.power sleep-inactive-ac-type 'nothing'
   gsettings set org.gnome.settings-daemon.plugins.power sleep-inactive-battery-type 'nothing'
   ```
2. Отключите сон по крышке на системном уровне (`systemd-logind`, работает даже на экране блокировки):
   ```bash
   sudo mkdir -p /etc/systemd/logind.conf.d
   printf "[Login]\nHandleLidSwitch=ignore\nHandleLidSwitchExternalPower=ignore\n" | sudo tee /etc/systemd/logind.conf.d/99-lid.conf
   sudo systemctl reload systemd-logind
   ```
   > Используйте именно `reload`, а не `restart`, чтобы не сбросить текущую Wayland-сессию!

---

### Шаг 5. Первое подключение телефона

1. На Wayland при первом старте сервиса на экране ноутбука появится системное окно **ScreenCast («Предоставить доступ к экрану»)** — подтвердите его (**Share / Поделиться**).
2. Проверьте, что агент слушает порт `8443`:
   ```bash
   systemctl --user status pocketdesk-agent
   ```
3. Выпустите одноразовый QR-код и PIN (действует 120 секунд):
   ```bash
   pocketdesk-agent pair
   ```
   *(Для системного сервиса из Варианта Б: `sudo pocketdesk-agent pair --data-dir /var/lib/pocketdesk`.)*
4. Включите **Tailscale** на смартфоне, отсканируйте QR-код камерой (или откройте напечатанный `Auto-Link` в браузере телефона).
5. При первом входе на `https://<TAILSCALE_IP>:8443` браузер покажет предупреждение о самоподписанном TLS-сертификате — нажмите **Дополнительно → Перейти на сайт** (подлинность хоста всё равно проверяется клиентом по `SPKI Pin` + `Ed25519`).
6. В меню браузера на телефоне нажмите **«Добавить на главный экран» / «Установить приложение»** — PWA запомнит ключи в IndexedDB и больше не потребует повторного QR-кода.

---

## 4. Быстрый запуск через Cloudflare Quick Tunnel

Если нужно подключиться **прямо сейчас без Tailscale и без домена**, используйте `--cloudflare` (требуется установленный `cloudflared`):

**Linux / macOS:**
```bash
cargo run --release -p pd-agent -- --pair-on-start --cloudflare --port 8443
```

**Windows (PowerShell):**
```powershell
.\target\release\pd-agent.exe --pair-on-start --cloudflare --port 8443
```

Агент сам поднимет временный HTTPS-адрес `https://....trycloudflare.com` (с валидным SSL-сертификатом) и вошьёт его в QR-код.

> **Ограничение:** при каждом перезапуске `--cloudflare` выдаёт новый случайный адрес `*.trycloudflare.com`. Для постоянного сервера лучше использовать Tailscale (раздел 3) или собственный домен (раздел 5).

---

## 5. Постоянный свой домен (Cloudflare Named Tunnel)

Подходит, если у вас есть **собственный домен**, добавленный в Cloudflare как DNS-зона (например `example.com`), и вы хотите открывать `https://desk.example.com` с любого устройства без VPN.

1. Авторизуйтесь в Cloudflare на ПК:
   ```bash
   cloudflared tunnel login
   ```
2. Создайте постоянный туннель и запишите `TUNNEL_UUID`:
   ```bash
   cloudflared tunnel create pocketdesk
   ```
3. Привяжите поддомен:
   ```bash
   cloudflared tunnel route dns pocketdesk desk.example.com
   ```
4. Создайте `~/.cloudflared/config.yml` (на Windows — `%USERPROFILE%\.cloudflared\config.yml`):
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
   *(В `ingress` можно добавить и другие ваши локальные веб-сервисы на других поддоменах.)*
5. Запустите туннель (`cloudflared tunnel run pocketdesk` или `sudo cloudflared service install`) и агент с флагом:
   ```bash
   --public-url https://desk.example.com
   ```

---

## 6. Автозапуск на macOS и Windows

### macOS (`LaunchAgent`)
На macOS агент должен работать в пользовательской графической сессии (`Aqua`), иначе macOS не разрешит захват экрана и ввод:
```bash
chmod +x deploy/macos/install-launchagent.sh
./deploy/macos/install-launchagent.sh
```
При первом запуске выдайте права **Запись экрана (Screen Recording)** и **Универсальный доступ (Accessibility)** в *Системные настройки → Конфиденциальность и безопасность* для `/usr/local/bin/pocketdesk-agent`.
Выпустить QR-код: `pocketdesk-agent pair`.

### Windows (`Task Scheduler`)
На Windows для захвата экрана (`ffmpeg gdigrab`) и ввода (`SendInput`) запускайте агент в интерактивной сессии пользователя (PowerShell от имени администратора):
```powershell
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-autostart.ps1
# С Tailscale / своим доменом:
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-autostart.ps1 -PublicUrl "https://<TAILSCALE_IP>:8443"
# Или с Cloudflare Quick Tunnel:
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-autostart.ps1 -Cloudflare
```
Выпустить свежий QR-код: `.\target\release\pd-agent.exe pair`.

---

## 7. Альтернатива: свой VPS + Caddy

1. На ПК пробросьте порт `8443` на VPS (для 24/7 оберните в `autossh` или `systemd`):
   ```bash
   ssh -N -R 127.0.0.1:8443:127.0.0.1:8443 user@your-vps.com
   ```
2. На VPS в **Caddy** настройте обратный прокси с WebSocket:
   ```caddy
   desk.yourdomain.com {
       reverse_proxy https://127.0.0.1:8443 {
           transport http {
               tls_insecure_skip_verify
           }
       }
   }
   ```
3. Запустите агент на ПК с `--public-url https://desk.yourdomain.com`.

---

## 8. Частые вопросы и диагностика

- **`uinput=Permission denied (os error 13)` в логе при старте**
  Убедитесь, что установили `99-pocketdesk-uinput.rules`, добавили пользователя в группу `input` (`sudo usermod -aG input,video,render "$USER"`) и **перелогинились / перезагрузились**.
- **Прошло 120 секунд, QR-код / PIN истёк**
  Ничего перезапускать не нужно — просто выполните `pocketdesk-agent pair` на работающем хосте.
- **Сменился телефон или нужно отозвать старое устройство**
  Посмотреть список доверенных устройств: `pocketdesk-agent devices`
  Отозвать доступ: `pocketdesk-agent revoke <DEVICE_ID>`
- **Как посмотреть логи user-сервиса на Linux**
  ```bash
  journalctl --user -u pocketdesk-agent -f
  ```
- **Не открывается страница на телефоне по Tailscale IP**
  1. Убедитесь, что Tailscale включён **и на ПК, и на телефоне** (`tailscale status`).
  2. Проверьте, что агент слушает порт: `ss -tulpn | grep 8443`.
  3. Если на Linux включён UFW/фаервол, разрешите входящий трафик по интерфейсу `tailscale0`:
     ```bash
     sudo ufw allow in on tailscale0 to any port 8443 proto tcp
     ```

---

## 9. Безопасность и GitHub

PocketDesk хранит все секреты, сертификаты и ключи **вне папки проекта**:
- **Linux**: `~/.local/share/pocketdesk/` (или `/var/lib/pocketdesk/` для системного юнита)
- **macOS**: `~/Library/Application Support/pocketdesk/`
- **Windows**: `%LOCALAPPDATA%\PocketDesk\`

В [.gitignore](../.gitignore) уже заблокированы:
- артефакты сборки (`target/`, `client/node_modules/`, `client/dist/`)
- ключи, сертификаты, хранилища и логи (`*.enc`, `*.seal`, `*.pem`, `*.key`, `*.crt`, `audit.jsonl`, `control.sock`, `control.port`, `data/`, `.env*`)

Перед публикацией своего форка на GitHub всегда проверяйте:
1. `git status` — нет ли внутри репозитория локальных конфигов с вашими IP/доменами или каталогов `--data-dir`.
2. `git log -1 --format="%an <%ae>"` — при желании скройте личную почту через `@users.noreply.github.com` в локальном `.git/config`.

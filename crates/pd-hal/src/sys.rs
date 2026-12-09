use anyhow::{Context, Result};
use chrono::Utc;
use pd_protocol::{SystemAction, TelemetrySnapshot};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Instant;
use sysinfo::{Components, Disks, System};
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{debug, warn};

#[cfg(target_os = "linux")]
use std::os::unix::io::OwnedFd;

pub struct SystemController {
    sys: Mutex<System>,
    disks: Mutex<Disks>,
    components: Mutex<Components>,
    started_at: Instant,
    #[cfg(target_os = "linux")]
    wakelock_fd: Mutex<Option<OwnedFd>>,
    #[cfg(target_os = "macos")]
    wakelock_child: Mutex<Option<tokio::process::Child>>,
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    wakelock_active: std::sync::atomic::AtomicBool,
    clipboard_seq: std::sync::atomic::AtomicU64,
    last_clipboard: Mutex<String>,
}

impl SystemController {
    pub fn new() -> Self {
        let mut sys = System::new_all();
        sys.refresh_all();
        let disks = Disks::new_with_refreshed_list();
        let components = Components::new_with_refreshed_list();
        Self {
            sys: Mutex::new(sys),
            disks: Mutex::new(disks),
            components: Mutex::new(components),
            started_at: Instant::now(),
            #[cfg(target_os = "linux")]
            wakelock_fd: Mutex::new(None),
            #[cfg(target_os = "macos")]
            wakelock_child: Mutex::new(None),
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            wakelock_active: std::sync::atomic::AtomicBool::new(false),
            clipboard_seq: std::sync::atomic::AtomicU64::new(0),
            last_clipboard: Mutex::new(String::new()),
        }
    }

    pub async fn telemetry(&self, session_type: &str, encoder_name: &str) -> TelemetrySnapshot {
        let (cpu_percent, ram_used_bytes, ram_total_bytes) = {
            let mut sys = self.sys.lock().await;
            sys.refresh_cpu_all();
            sys.refresh_memory();
            (
                sys.global_cpu_usage(),
                sys.used_memory(),
                sys.total_memory(),
            )
        };

        let (disk_used_bytes, disk_total_bytes) = {
            let mut disks = self.disks.lock().await;
            disks.refresh();
            let mut used = 0u64;
            let mut total = 0u64;
            for d in disks.list() {
                if d.mount_point() == std::path::Path::new("/")
                    || d.mount_point() == std::path::Path::new("C:\\")
                {
                    total = d.total_space();
                    used = total.saturating_sub(d.available_space());
                    break;
                }
            }
            if total == 0 {
                if let Some(first) = disks.list().first() {
                    total = first.total_space();
                    used = total.saturating_sub(first.available_space());
                }
            }
            (used, total)
        };

        let temp_celsius = {
            let mut comps = self.components.lock().await;
            comps.refresh();
            let max_c = comps
                .list()
                .iter()
                .map(|c| c.temperature())
                .filter(|t| *t > 0.0 && *t < 150.0)
                .reduce(f32::max);
            max_c.or_else(read_linux_thermal_fallback)
        };

        let (battery_percent, battery_charging) = read_battery_status();
        let (volume_percent, volume_muted) = read_volume_status().await;
        let brightness_percent = read_brightness_percent();
        let wakelock_active = self.is_wakelock_active().await;
        let keyboard_layout = read_keyboard_layout().await;

        TelemetrySnapshot {
            timestamp_ms: Utc::now().timestamp_millis(),
            cpu_percent,
            ram_used_bytes,
            ram_total_bytes,
            disk_used_bytes,
            disk_total_bytes,
            temp_celsius,
            battery_percent,
            battery_charging,
            volume_percent,
            volume_muted,
            brightness_percent,
            wakelock_active,
            session_type: session_type.to_string(),
            encoder_name: encoder_name.to_string(),
            uptime_secs: self.started_at.elapsed().as_secs(),
            keyboard_layout,
        }
    }

    pub async fn is_wakelock_active(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.wakelock_fd.lock().await.is_some()
        }
        #[cfg(target_os = "macos")]
        {
            self.wakelock_child.lock().await.is_some()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            self.wakelock_active
                .load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    pub async fn set_wakelock(&self, enabled: bool) -> Result<bool> {
        #[cfg(target_os = "linux")]
        {
            let mut guard = self.wakelock_fd.lock().await;
            if enabled && guard.is_none() {
                match acquire_linux_wakelock().await {
                    Ok(fd) => {
                        *guard = Some(fd);
                        return Ok(true);
                    }
                    Err(e) => {
                        warn!(error = %e, "login1 WakeLock inhibit unavailable");
                        return Err(e);
                    }
                }
            } else if !enabled {
                *guard = None;
                return Ok(false);
            }
            Ok(guard.is_some())
        }
        #[cfg(target_os = "macos")]
        {
            let mut guard = self.wakelock_child.lock().await;
            if enabled && guard.is_none() {
                let pid = std::process::id().to_string();
                let child = Command::new("caffeinate")
                    .args(["-d", "-i", "-s", "-w", &pid])
                    .kill_on_drop(true)
                    .spawn()?;
                *guard = Some(child);
                return Ok(true);
            } else if !enabled {
                if let Some(mut c) = guard.take() {
                    let _ = c.kill().await;
                }
                return Ok(false);
            }
            Ok(guard.is_some())
        }
        #[cfg(windows)]
        {
            crate::windows::set_wakelock(enabled)?;
            self.wakelock_active
                .store(enabled, std::sync::atomic::Ordering::Relaxed);
            Ok(enabled)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            self.wakelock_active
                .store(enabled, std::sync::atomic::Ordering::Relaxed);
            Ok(enabled)
        }
    }

    pub async fn execute_action(
        &self,
        action: &SystemAction,
        input: &Arc<dyn crate::InputBackend>,
    ) -> Result<String> {
        match action {
            SystemAction::GetTelemetry => Ok("telemetry requested".into()),
            SystemAction::SetVolume { percent, muted } => {
                set_volume_level((*percent).min(150), *muted).await?;
                Ok(format!("volume set to {percent}% (muted={muted})"))
            }
            SystemAction::SetBrightness { percent } => {
                set_brightness_level((*percent).min(100)).await?;
                Ok(format!("brightness set to {percent}%"))
            }
            SystemAction::LockScreen => {
                lock_screen().await?;
                Ok("session locked".into())
            }
            SystemAction::UnlockInject { password } => {
                // Type password and press Enter via kernel/OS input injection (works on lock screen via uinput/SendInput)
                input.type_text(password)?;
                input.key(28, true, pd_protocol::KeyModifiers::default())?;
                input.key(28, false, pd_protocol::KeyModifiers::default())?;
                Ok("unlock credentials injected".into())
            }
            SystemAction::SetWakeLock { enabled } => {
                let active = self.set_wakelock(*enabled).await?;
                Ok(format!("wakelock active={active}"))
            }
            SystemAction::SwitchLayout => {
                switch_keyboard_layout(input).await?;
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                let layout = read_keyboard_layout().await.unwrap_or_else(|| "next".into());
                Ok(format!("keyboard layout switched ({layout})"))
            }
            SystemAction::Reboot { confirm } => {
                if !*confirm {
                    anyhow::bail!("reboot requires confirm=true");
                }
                trigger_reboot().await?;
                Ok("reboot initiated".into())
            }
            SystemAction::Shutdown { confirm } => {
                if !*confirm {
                    anyhow::bail!("shutdown requires confirm=true");
                }
                trigger_shutdown().await?;
                Ok("shutdown initiated".into())
            }
            SystemAction::StopAgent { confirm } => {
                if !*confirm {
                    anyhow::bail!("stop agent requires confirm=true");
                }
                Ok("PocketDesk agent stopping".into())
            }
            SystemAction::WakeOnLan { mac, broadcast_ip } => {
                send_wake_on_lan(mac, broadcast_ip.as_deref())?;
                Ok(format!("Wake-on-LAN magic packet dispatched to {mac}"))
            }
            SystemAction::GetAuditLog { .. } => Ok("audit log fetched".into()),
        }
    }

    pub async fn set_clipboard(&self, text: &str) -> Result<()> {
        {
            let mut last = self.last_clipboard.lock().await;
            *last = text.to_string();
        }
        let owned = text.to_string();
        let res = tokio::task::spawn_blocking(move || {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                cb.set_text(owned.clone()).map_err(|e| anyhow::anyhow!("{e}"))?;
                return Ok(());
            }
            Err::<(), anyhow::Error>(anyhow::anyhow!("arboard unavailable"))
        })
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));

        if res.is_err() {
            #[cfg(target_os = "linux")]
            {
                use tokio::io::AsyncWriteExt;
                if let Ok(mut child) = Command::new("wl-copy")
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(text.as_bytes()).await;
                    }
                    let _ = child.wait().await;
                    return Ok(());
                }
            }
            debug!("clipboard backend unavailable in headless environment; cached in memory");
        }
        Ok(())
    }

    pub async fn poll_clipboard_change(&self) -> Option<(String, u64)> {
        let current = tokio::task::spawn_blocking(|| {
            arboard::Clipboard::new()
                .ok()
                .and_then(|mut cb| cb.get_text().ok())
        })
        .await
        .ok()
        .flatten();

        let text = current?;
        let mut last = self.last_clipboard.lock().await;
        if text != *last && !text.is_empty() && text.len() <= 262_144 {
            *last = text.clone();
            let seq = self
                .clipboard_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            return Some((text, seq));
        }
        None
    }
}

#[cfg(target_os = "linux")]
async fn acquire_linux_wakelock() -> Result<OwnedFd> {
    let conn = zbus::Connection::system().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let fd: zbus::zvariant::OwnedFd = proxy
        .call(
            "Inhibit",
            &(
                "sleep:idle",
                "PocketDesk",
                "Active remote desktop/terminal session",
                "block",
            ),
        )
        .await?;
    Ok(fd.into())
}

fn read_linux_thermal_fallback() -> Option<f32> {
    #[cfg(target_os = "linux")]
    {
        let entries = std::fs::read_dir("/sys/class/thermal").ok()?;
        let mut max_temp: Option<f32> = None;
        for entry in entries.flatten() {
            let p = entry.path().join("temp");
            if let Ok(raw) = std::fs::read_to_string(p) {
                if let Ok(milli) = raw.trim().parse::<f32>() {
                    let c = if milli > 200.0 { milli / 1000.0 } else { milli };
                    max_temp = Some(max_temp.map_or(c, |m| m.max(c)));
                }
            }
        }
        max_temp
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("defaults")
            .args(["read", "com.apple.HIToolbox", "AppleSelectedInputSources"])
            .output()
            .await
        {
            let s = String::from_utf8_lossy(&out.stdout);
            if s.contains("Russian") {
                return Some("RU".into());
            }
            if s.contains("Ukrainian") {
                return Some("UA".into());
            }
            if s.contains("U.S.") || s.contains("ABC") {
                return Some("US".into());
            }
        }
        None
    }
    #[cfg(windows)]
    {
        crate::windows::read_keyboard_layout()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

fn read_battery_status() -> (Option<f32>, Option<bool>) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("BAT") {
                    continue;
                }
                let cap = std::fs::read_to_string(entry.path().join("capacity"))
                    .ok()
                    .and_then(|s| s.trim().parse::<f32>().ok());
                let status = std::fs::read_to_string(entry.path().join("status")).ok();
                let charging = status.map(|s| {
                    let t = s.trim();
                    t.eq_ignore_ascii_case("Charging") || t.eq_ignore_ascii_case("Full")
                });
                if cap.is_some() {
                    return (cap, charging);
                }
            }
        }
        (None, None)
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("pmset")
            .args(["-g", "batt"])
            .output()
        {
            let s = String::from_utf8_lossy(&out.stdout);
            let charging = s.contains("AC Power") || s.contains("charging");
            for tok in s.split_whitespace() {
                if let Some(num) = tok.strip_suffix("%;").or_else(|| tok.strip_suffix('%')) {
                    if let Ok(pct) = num.parse::<f32>() {
                        return (Some(pct), Some(charging));
                    }
                }
            }
        }
        (None, None)
    }
    #[cfg(windows)]
    {
        crate::windows::read_battery_status()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        (None, None)
    }
}

async fn read_volume_status() -> (Option<u8>, Option<bool>) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
            .output()
            .await
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                // Output format: "Volume: 0.45" or "Volume: 0.45 [MUTED]"
                let muted = s.contains("MUTED");
                for tok in s.split_whitespace() {
                    if let Ok(v) = tok.parse::<f32>() {
                        return (Some((v * 100.0).round().clamp(0.0, 150.0) as u8), Some(muted));
                    }
                }
            }
        }
        (None, None)
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("osascript")
            .args(["-e", "get volume settings"])
            .output()
            .await
        {
            let s = String::from_utf8_lossy(&out.stdout);
            let muted = s.contains("output muted:true");
            if let Some(pos) = s.find("output volume:") {
                let rest = &s[pos + 14..];
                if let Some(num_str) = rest.split(',').next() {
                    if let Ok(v) = num_str.trim().parse::<u8>() {
                        return (Some(v), Some(muted));
                    }
                }
            }
        }
        (None, None)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        (None, None)
    }
}

async fn set_volume_level(percent: u8, muted: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let ratio = format!("{:.2}", f32::from(percent) / 100.0);
        let status = Command::new("wpctl")
            .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &ratio])
            .status()
            .await;
        if let Ok(st) = status {
            if st.success() {
                let mute_arg = if muted { "1" } else { "0" };
                let _ = Command::new("wpctl")
                    .args(["set-mute", "@DEFAULT_AUDIO_SINK@", mute_arg])
                    .status()
                    .await;
                return Ok(());
            }
        }
        let pct_arg = format!("{percent}%");
        let st2 = Command::new("pactl")
            .args(["set-sink-volume", "@DEFAULT_SINK@", &pct_arg])
            .status()
            .await
            .context("neither wpctl nor pactl succeeded")?;
        if !st2.success() {
            anyhow::bail!("pactl exited with {st2}");
        }
        let _ = Command::new("pactl")
            .args([
                "set-sink-mute",
                "@DEFAULT_SINK@",
                if muted { "1" } else { "0" },
            ])
            .status()
            .await;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let vol = percent.min(100);
        let script = format!("set volume output volume {vol} output muted {muted}");
        let st = Command::new("osascript")
            .args(["-e", &script])
            .status()
            .await?;
        if !st.success() {
            anyhow::bail!("osascript volume exited with {st}");
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (percent, muted);
        Ok(())
    }
}

fn read_brightness_percent() -> Option<u8> {
    #[cfg(target_os = "linux")]
    {
        let entries = std::fs::read_dir("/sys/class/backlight").ok()?;
        for entry in entries.flatten() {
            let cur = std::fs::read_to_string(entry.path().join("brightness"))
                .ok()
                .and_then(|s| s.trim().parse::<f32>().ok());
            let max = std::fs::read_to_string(entry.path().join("max_brightness"))
                .ok()
                .and_then(|s| s.trim().parse::<f32>().ok());
            if let (Some(c), Some(m)) = (cur, max) {
                if m > 0.0 {
                    return Some(((c / m) * 100.0).round().clamp(0.0, 100.0) as u8);
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("defaults")
            .args(["read", "com.apple.HIToolbox", "AppleSelectedInputSources"])
            .output()
            .await
        {
            let s = String::from_utf8_lossy(&out.stdout);
            if s.contains("Russian") {
                return Some("RU".into());
            }
            if s.contains("Ukrainian") {
                return Some("UA".into());
            }
            if s.contains("U.S.") || s.contains("ABC") {
                return Some("US".into());
            }
        }
        None
    }
    #[cfg(windows)]
    {
        crate::windows::read_keyboard_layout()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

async fn set_brightness_level(percent: u8) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/backlight") {
            for entry in entries.flatten() {
                let max_p = entry.path().join("max_brightness");
                let cur_p = entry.path().join("brightness");
                if let Ok(max_raw) = std::fs::read_to_string(&max_p) {
                    if let Ok(max_val) = max_raw.trim().parse::<u64>() {
                        let target = ((max_val as f64) * (f64::from(percent) / 100.0))
                            .round()
                            .max(1.0) as u64;
                        if std::fs::write(&cur_p, target.to_string()).is_ok() {
                            return Ok(());
                        }
                    }
                }
            }
        }
        // Fallback: GNOME SettingsDaemon D-Bus brightness setter
        let conn = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.SettingsDaemon.Power",
            "/org/gnome/SettingsDaemon/Power",
            "org.freedesktop.DBus.Properties",
        )
        .await?;
        proxy
            .call::<_, _, ()>(
                "Set",
                &(
                    "org.gnome.SettingsDaemon.Power.Screen",
                    "Brightness",
                    zbus::zvariant::Value::I32(i32::from(percent)),
                ),
            )
            .await?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = percent;
        Ok(())
    }
}

async fn lock_screen() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let st = Command::new("loginctl").arg("lock-session").status().await;
        if let Ok(s) = st {
            if s.success() {
                return Ok(());
            }
        }
        let conn = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.ScreenSaver",
            "/org/gnome/ScreenSaver",
            "org.gnome.ScreenSaver",
        )
        .await?;
        proxy.call::<_, _, ()>("Lock", &()).await?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new(
            "/System/Library/CoreServices/Menu Extras/User.menu/Contents/Resources/CGSession",
        )
        .arg("-suspend")
        .status()
        .await;
        Ok(())
    }
    #[cfg(windows)]
    {
        crate::windows::lock_workstation()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Ok(())
    }
}

async fn trigger_reboot() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let st = Command::new("systemctl").arg("reboot").status().await?;
        if !st.success() {
            anyhow::bail!("systemctl reboot exited with {st}");
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let st = Command::new("osascript")
            .args(["-e", "tell application \"System Events\" to restart"])
            .status()
            .await?;
        if !st.success() {
            anyhow::bail!("osascript restart exited with {st}");
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        crate::windows::reboot_system()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Ok(())
    }
}

async fn trigger_shutdown() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let st = Command::new("systemctl").arg("poweroff").status().await?;
        if !st.success() {
            anyhow::bail!("systemctl poweroff exited with {st}");
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let st = Command::new("osascript")
            .args(["-e", "tell application \"System Events\" to shut down"])
            .status()
            .await?;
        if !st.success() {
            anyhow::bail!("osascript shut down exited with {st}");
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        crate::windows::shutdown_system()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Ok(())
    }
}

pub fn send_wake_on_lan(mac_str: &str, broadcast_ip: Option<&str>) -> Result<()> {
    let cleaned: String = mac_str
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if cleaned.len() != 12 {
        anyhow::bail!("invalid MAC address: {mac_str}");
    }
    let mut mac = [0u8; 6];
    for (i, slot) in mac.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16)?;
    }
    let mut pkt = Vec::with_capacity(102);
    pkt.extend_from_slice(&[0xFFu8; 6]);
    for _ in 0..16 {
        pkt.extend_from_slice(&mac);
    }
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    let addr: SocketAddr = format!("{}:9", broadcast_ip.unwrap_or("255.255.255.255")).parse()?;
    sock.send_to(&pkt, addr)?;
    Ok(())
}

async fn read_keyboard_layout() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        for key in ["mru-sources", "sources"] {
            if let Ok(out) = Command::new("gsettings")
                .args(["get", "org.gnome.desktop.input-sources", key])
                .output()
                .await
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout);
                    if let Some(code) = parse_gnome_first_layout(&s) {
                        return Some(code);
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("defaults")
            .args(["read", "com.apple.HIToolbox", "AppleSelectedInputSources"])
            .output()
            .await
        {
            let s = String::from_utf8_lossy(&out.stdout);
            if s.contains("Russian") {
                return Some("RU".into());
            }
            if s.contains("Ukrainian") {
                return Some("UA".into());
            }
            if s.contains("U.S.") || s.contains("ABC") {
                return Some("US".into());
            }
        }
        None
    }
    #[cfg(windows)]
    {
        crate::windows::read_keyboard_layout()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn parse_gnome_first_layout(raw: &str) -> Option<String> {
    // Format: [('xkb', 'ru'), ('xkb', 'us')]
    let marker = "'xkb', '";
    let idx = raw.find(marker)? + marker.len();
    let rest = &raw[idx..];
    let end = rest.find('\'')?;
    let code = rest[..end].split('+').next()?.trim();
    if code.is_empty() {
        None
    } else {
        Some(code.to_ascii_uppercase())
    }
}

async fn switch_keyboard_layout(input: &Arc<dyn crate::InputBackend>) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.input-sources", "xkb-options"])
            .output()
            .await
        {
            if out.status.success() {
                let opts = String::from_utf8_lossy(&out.stdout);
                if opts.contains("grp:alt_shift_toggle") {
                    input.key(56, true, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::SHIFT))?;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    input.key(56, false, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::SHIFT))?;
                    return Ok(());
                }
                if opts.contains("grp:ctrl_shift_toggle") {
                    input.key(29, true, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::SHIFT))?;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    input.key(29, false, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::SHIFT))?;
                    return Ok(());
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Standard macOS layout switcher: Ctrl + Space (EVDEV 57)
        input.key(57, true, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::CTRL))?;
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        input.key(57, false, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::CTRL))?;
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Standard GNOME Wayland / Windows shortcut: Super + Space (EVDEV 57)
        input.key(57, true, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::SUPER))?;
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        input.key(57, false, pd_protocol::KeyModifiers(pd_protocol::KeyModifiers::SUPER))?;
        Ok(())
    }
}

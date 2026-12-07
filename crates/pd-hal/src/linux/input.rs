use anyhow::Result;
use ashpd::desktop::{
    PersistMode,
    remote_desktop::{DeviceType, KeyState, RemoteDesktop},
    screencast::{CursorMode, Screencast, SourceType},
};
use evdev::{
    AbsInfo, AbsoluteAxisType, AttributeSet, BusType, EventType, InputEvent as EvdevEvent,
    InputId, Key, RelativeAxisType, UinputAbsSetup,
    uinput::{VirtualDevice, VirtualDeviceBuilder},
};
use pd_protocol::{KeyModifiers, MouseButton};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::mpsc;
use tracing::warn;
use x11rb::connection::Connection;
use x11rb::protocol::xtest::ConnectionExt as XTestExt;

use crate::InputBackend;
use crate::linux::capture::PortalPipeWireSource;

/// Kernel-level virtual mouse + keyboard + tablet via `/dev/uinput`.
/// Works across Wayland, X11, TTY, and GDM/SDDM lock screens.
pub struct UinputBackend {
    dev: Mutex<VirtualDevice>,
    abs_dev: Option<Mutex<VirtualDevice>>,
    count: AtomicU64,
}

impl UinputBackend {
    pub fn try_open() -> Result<Self> {
        let mut keys = AttributeSet::<Key>::new();
        for code in 1..=248u16 {
            keys.insert(Key::new(code));
        }
        keys.insert(Key::BTN_LEFT);
        keys.insert(Key::BTN_RIGHT);
        keys.insert(Key::BTN_MIDDLE);
        keys.insert(Key::BTN_SIDE);
        keys.insert(Key::BTN_EXTRA);

        let mut rel = AttributeSet::<RelativeAxisType>::new();
        rel.insert(RelativeAxisType::REL_X);
        rel.insert(RelativeAxisType::REL_Y);
        rel.insert(RelativeAxisType::REL_WHEEL);
        rel.insert(RelativeAxisType::REL_HWHEEL);

        let dev = VirtualDeviceBuilder::new()?
            .name("PocketDesk Virtual HID")
            .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1D6B, 0x5044, 1))
            .with_keys(&keys)?
            .with_relative_axes(&rel)?
            .build()?;

        // Separate absolute tablet device so libinput maps ABS_X/ABS_Y 1:1 on Wayland
        let mut tablet_keys = AttributeSet::<Key>::new();
        tablet_keys.insert(Key::BTN_LEFT);
        tablet_keys.insert(Key::BTN_RIGHT);
        tablet_keys.insert(Key::BTN_MIDDLE);
        tablet_keys.insert(Key::BTN_TOOL_PEN);
        let abs_x = UinputAbsSetup::new(
            AbsoluteAxisType::ABS_X,
            AbsInfo::new(0, 0, 65535, 0, 0, 1),
        );
        let abs_y = UinputAbsSetup::new(
            AbsoluteAxisType::ABS_Y,
            AbsInfo::new(0, 0, 65535, 0, 0, 1),
        );
        let abs_dev = VirtualDeviceBuilder::new()
            .and_then(|b| {
                b.name("PocketDesk Virtual Tablet")
                    .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1D6B, 0x5045, 1))
                    .with_keys(&tablet_keys)?
                    .with_absolute_axis(&abs_x)?
                    .with_absolute_axis(&abs_y)?
                    .build()
            })
            .ok()
            .map(Mutex::new);

        Ok(Self {
            dev: Mutex::new(dev),
            abs_dev,
            count: AtomicU64::new(0),
        })
    }

    fn emit(&self, events: &[EvdevEvent]) -> Result<()> {
        let mut dev = self
            .dev
            .lock()
            .map_err(|_| anyhow::anyhow!("uinput mutex poisoned"))?;
        dev.emit(events)?;
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

impl InputBackend for UinputBackend {
    fn backend_name(&self) -> &'static str {
        "linux-uinput"
    }

    fn move_rel(&self, dx: i16, dy: i16) -> Result<()> {
        self.emit(&[
            EvdevEvent::new(EventType::RELATIVE, RelativeAxisType::REL_X.0, i32::from(dx)),
            EvdevEvent::new(EventType::RELATIVE, RelativeAxisType::REL_Y.0, i32::from(dy)),
        ])
    }

    fn move_abs(&self, x_norm: u16, y_norm: u16) -> Result<()> {
        if let Some(ref abs) = self.abs_dev {
            let mut dev = abs
                .lock()
                .map_err(|_| anyhow::anyhow!("uinput abs mutex poisoned"))?;
            dev.emit(&[
                EvdevEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_X.0,
                    i32::from(x_norm),
                ),
                EvdevEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_Y.0,
                    i32::from(y_norm),
                ),
            ])?;
            self.count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<()> {
        let key = match button {
            MouseButton::Left => Key::BTN_LEFT,
            MouseButton::Right => Key::BTN_RIGHT,
            MouseButton::Middle => Key::BTN_MIDDLE,
            MouseButton::Back => Key::BTN_SIDE,
            MouseButton::Forward => Key::BTN_EXTRA,
        };
        self.emit(&[EvdevEvent::new(
            EventType::KEY,
            key.0,
            if pressed { 1 } else { 0 },
        )])
    }

    fn scroll(&self, dx: i16, dy: i16) -> Result<()> {
        let mut evs = Vec::with_capacity(2);
        if dy != 0 {
            evs.push(EvdevEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_WHEEL.0,
                i32::from(-dy),
            ));
        }
        if dx != 0 {
            evs.push(EvdevEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_HWHEEL.0,
                i32::from(dx),
            ));
        }
        if !evs.is_empty() {
            self.emit(&evs)?;
        }
        Ok(())
    }

    fn key(&self, evdev_code: u16, pressed: bool, modifiers: KeyModifiers) -> Result<()> {
        let val = if pressed { 1 } else { 0 };
        let mut evs = Vec::with_capacity(5);
        if pressed {
            if modifiers.has(KeyModifiers::CTRL) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTCTRL.0, 1));
            }
            if modifiers.has(KeyModifiers::ALT) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTALT.0, 1));
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTSHIFT.0, 1));
            }
            if modifiers.has(KeyModifiers::SUPER) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTMETA.0, 1));
            }
        }
        evs.push(EvdevEvent::new(EventType::KEY, evdev_code, val));
        if !pressed && modifiers.0 != 0 {
            if modifiers.has(KeyModifiers::SUPER) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTMETA.0, 0));
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTSHIFT.0, 0));
            }
            if modifiers.has(KeyModifiers::ALT) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTALT.0, 0));
            }
            if modifiers.has(KeyModifiers::CTRL) {
                evs.push(EvdevEvent::new(EventType::KEY, Key::KEY_LEFTCTRL.0, 0));
            }
        }
        self.emit(&evs)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        type_text_with_unicode_fallback(self, text)
    }

    fn stats_dispatched(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

enum PortalInputCmd {
    MoveRel(f64, f64),
    MoveAbs(u32, f64, f64),
    Button(i32, bool),
    Scroll(f64, f64),
    Key(i32, bool),
}

pub struct PortalSession {
    tx: mpsc::UnboundedSender<PortalInputCmd>,
    stream_node: u32,
    count: AtomicU64,
}

impl PortalSession {
    pub async fn connect() -> Result<(Self, Option<PortalPipeWireSource>)> {
        let remote = RemoteDesktop::new().await?;
        let screencast = Screencast::new().await?;
        let session = remote.create_session().await?;

        remote
            .select_devices(
                &session,
                DeviceType::Keyboard | DeviceType::Pointer,
                None,
                PersistMode::ExplicitlyRevoked,
            )
            .await?;

        screencast
            .select_sources(
                &session,
                CursorMode::Embedded,
                SourceType::Monitor | SourceType::Window,
                false,
                None,
                PersistMode::ExplicitlyRevoked,
            )
            .await?;

        let response = remote.start(&session, None).await?.response()?;
        let streams = response.streams();
        let (pw_source, node_id, width, height) = if let Some(s) = streams.and_then(|arr| arr.first()) {
            let fd = screencast.open_pipe_wire_remote(&session).await?;
            let (w, h) = s.size().unwrap_or((1920, 1080));
            (
                Some(PortalPipeWireSource {
                    pw_fd: fd,
                    node_id: s.pipe_wire_node_id(),
                    width: w.max(640) as u32,
                    height: h.max(360) as u32,
                }),
                s.pipe_wire_node_id(),
                w.max(640) as f64,
                h.max(360) as f64,
            )
        } else {
            (None, 0, 1920.0, 1080.0)
        };

        let (tx, mut rx) = mpsc::unbounded_channel::<PortalInputCmd>();
        tokio::spawn(async move {
            let _keep_screencast = screencast;
            while let Some(cmd) = rx.recv().await {
                let res = match cmd {
                    PortalInputCmd::MoveRel(dx, dy) => {
                        remote.notify_pointer_motion(&session, dx, dy).await
                    }
                    PortalInputCmd::MoveAbs(stream, x_pct, y_pct) => {
                        if stream != 0 {
                            remote
                                .notify_pointer_motion_absolute(
                                    &session,
                                    stream,
                                    x_pct * width,
                                    y_pct * height,
                                )
                                .await
                        } else {
                            Ok(())
                        }
                    }
                    PortalInputCmd::Button(btn, pressed) => {
                        remote
                            .notify_pointer_button(
                                &session,
                                btn,
                                if pressed {
                                    KeyState::Pressed
                                } else {
                                    KeyState::Released
                                },
                            )
                            .await
                    }
                    PortalInputCmd::Scroll(dx, dy) => {
                        remote.notify_pointer_axis(&session, dx, dy, true).await
                    }
                    PortalInputCmd::Key(code, pressed) => {
                        remote
                            .notify_keyboard_keycode(
                                &session,
                                code,
                                if pressed {
                                    KeyState::Pressed
                                } else {
                                    KeyState::Released
                                },
                            )
                            .await
                    }
                };
                if let Err(e) = res {
                    warn!(error = %e, "portal input event error");
                }
            }
        });

        Ok((
            Self {
                tx,
                stream_node: node_id,
                count: AtomicU64::new(0),
            },
            pw_source,
        ))
    }
}

impl InputBackend for PortalSession {
    fn backend_name(&self) -> &'static str {
        "wayland-xdg-portal"
    }

    fn move_rel(&self, dx: i16, dy: i16) -> Result<()> {
        let _ = self.tx.send(PortalInputCmd::MoveRel(f64::from(dx), f64::from(dy)));
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn move_abs(&self, x_norm: u16, y_norm: u16) -> Result<()> {
        let _ = self.tx.send(PortalInputCmd::MoveAbs(
            self.stream_node,
            f64::from(x_norm) / 65535.0,
            f64::from(y_norm) / 65535.0,
        ));
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<()> {
        let btn = match button {
            MouseButton::Left => 272,
            MouseButton::Right => 273,
            MouseButton::Middle => 274,
            MouseButton::Back => 275,
            MouseButton::Forward => 276,
        };
        let _ = self.tx.send(PortalInputCmd::Button(btn, pressed));
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn scroll(&self, dx: i16, dy: i16) -> Result<()> {
        let _ = self.tx.send(PortalInputCmd::Scroll(
            f64::from(dx) * 12.0,
            f64::from(dy) * 12.0,
        ));
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn key(&self, evdev_code: u16, pressed: bool, modifiers: KeyModifiers) -> Result<()> {
        if pressed {
            if modifiers.has(KeyModifiers::CTRL) {
                let _ = self.tx.send(PortalInputCmd::Key(29, true));
            }
            if modifiers.has(KeyModifiers::ALT) {
                let _ = self.tx.send(PortalInputCmd::Key(56, true));
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                let _ = self.tx.send(PortalInputCmd::Key(42, true));
            }
            if modifiers.has(KeyModifiers::SUPER) {
                let _ = self.tx.send(PortalInputCmd::Key(125, true));
            }
        }
        let _ = self.tx.send(PortalInputCmd::Key(i32::from(evdev_code), pressed));
        if !pressed && modifiers.0 != 0 {
            if modifiers.has(KeyModifiers::SUPER) {
                let _ = self.tx.send(PortalInputCmd::Key(125, false));
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                let _ = self.tx.send(PortalInputCmd::Key(42, false));
            }
            if modifiers.has(KeyModifiers::ALT) {
                let _ = self.tx.send(PortalInputCmd::Key(56, false));
            }
            if modifiers.has(KeyModifiers::CTRL) {
                let _ = self.tx.send(PortalInputCmd::Key(29, false));
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<()> {
        type_text_with_unicode_fallback(self, text)
    }

    fn stats_dispatched(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

pub struct X11InputBackend {
    conn: Mutex<x11rb::rust_connection::RustConnection>,
    root: u32,
    width: u16,
    height: u16,
    count: AtomicU64,
}

impl X11InputBackend {
    pub fn try_connect() -> Result<Self> {
        let (conn, screen_num) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        let width = screen.width_in_pixels;
        let height = screen.height_in_pixels;
        Ok(Self {
            conn: Mutex::new(conn),
            root,
            width,
            height,
            count: AtomicU64::new(0),
        })
    }
}

impl InputBackend for X11InputBackend {
    fn backend_name(&self) -> &'static str {
        "x11-xtest"
    }

    fn move_rel(&self, dx: i16, dy: i16) -> Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("x11 mutex"))?;
        // XTest MotionNotify=6 with detail=1 performs relative pointer motion (detail=0 is absolute warp!)
        conn.xtest_fake_input(6, 1, 0, self.root, dx, dy, 0)?;
        conn.flush()?;
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn move_abs(&self, x_norm: u16, y_norm: u16) -> Result<()> {
        let px = ((u32::from(x_norm) * u32::from(self.width)) / 65535) as i16;
        let py = ((u32::from(y_norm) * u32::from(self.height)) / 65535) as i16;
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("x11 mutex"))?;
        conn.xtest_fake_input(6, 0, 0, self.root, px, py, 0)?;
        conn.flush()?;
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<()> {
        let xbtn = match button {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 3,
            MouseButton::Back => 8,
            MouseButton::Forward => 9,
        };
        let ev_type = if pressed { 4 } else { 5 }; // ButtonPress=4, ButtonRelease=5
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("x11 mutex"))?;
        conn.xtest_fake_input(ev_type, xbtn, 0, self.root, 0, 0, 0)?;
        conn.flush()?;
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn scroll(&self, _dx: i16, dy: i16) -> Result<()> {
        if dy == 0 {
            return Ok(());
        }
        let xbtn = if dy < 0 { 4 } else { 5 };
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("x11 mutex"))?;
        for _ in 0..dy.abs().min(10) {
            conn.xtest_fake_input(4, xbtn, 0, self.root, 0, 0, 0)?;
            conn.xtest_fake_input(5, xbtn, 0, self.root, 0, 0, 0)?;
        }
        conn.flush()?;
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn key(&self, evdev_code: u16, pressed: bool, modifiers: KeyModifiers) -> Result<()> {
        // X11 keycode = Linux evdev + 8
        let xkey = u8::try_from(evdev_code.saturating_add(8)).unwrap_or(0);
        if xkey == 0 {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("x11 mutex"))?;
        if pressed && modifiers.0 != 0 {
            if modifiers.has(KeyModifiers::CTRL) {
                conn.xtest_fake_input(2, 29 + 8, 0, self.root, 0, 0, 0)?;
            }
            if modifiers.has(KeyModifiers::ALT) {
                conn.xtest_fake_input(2, 56 + 8, 0, self.root, 0, 0, 0)?;
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                conn.xtest_fake_input(2, 42 + 8, 0, self.root, 0, 0, 0)?;
            }
            if modifiers.has(KeyModifiers::SUPER) {
                conn.xtest_fake_input(2, 125 + 8, 0, self.root, 0, 0, 0)?;
            }
        }
        let ev_type = if pressed { 2 } else { 3 }; // KeyPress=2, KeyRelease=3
        conn.xtest_fake_input(ev_type, xkey, 0, self.root, 0, 0, 0)?;
        if !pressed && modifiers.0 != 0 {
            if modifiers.has(KeyModifiers::SUPER) {
                conn.xtest_fake_input(3, 125 + 8, 0, self.root, 0, 0, 0)?;
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                conn.xtest_fake_input(3, 42 + 8, 0, self.root, 0, 0, 0)?;
            }
            if modifiers.has(KeyModifiers::ALT) {
                conn.xtest_fake_input(3, 56 + 8, 0, self.root, 0, 0, 0)?;
            }
            if modifiers.has(KeyModifiers::CTRL) {
                conn.xtest_fake_input(3, 29 + 8, 0, self.root, 0, 0, 0)?;
            }
        }
        conn.flush()?;
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<()> {
        type_text_with_unicode_fallback(self, text)
    }

    fn stats_dispatched(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

fn type_text_with_unicode_fallback(backend: &dyn InputBackend, text: &str) -> Result<()> {
    let is_ru = if text.is_ascii() {
        false
    } else {
        is_host_ru_layout()
    };

    for ch in text.chars() {
        if let Some((code, shift)) = ascii_to_evdev(ch) {
            tap_key_with_shift(backend, code, shift)?;
        } else if is_ru {
            if let Some((code, shift)) = cyrillic_to_evdev(ch) {
                tap_key_with_shift(backend, code, shift)?;
            } else {
                type_unicode_ibus(backend, ch)?;
            }
        } else {
            type_unicode_ibus(backend, ch)?;
        }
    }
    Ok(())
}

fn tap_key_with_shift(backend: &dyn InputBackend, code: u16, shift: bool) -> Result<()> {
    let mods = if shift {
        KeyModifiers(KeyModifiers::SHIFT)
    } else {
        KeyModifiers::default()
    };
    backend.key(code, true, mods)?;
    backend.key(code, false, mods)?;
    Ok(())
}

fn type_unicode_ibus(backend: &dyn InputBackend, ch: char) -> Result<()> {
    // GTK / IBus Unicode input: Ctrl+Shift+U, hex codepoint, Enter (works in GNOME Terminal, Chrome, GTK)
    let cs = KeyModifiers(KeyModifiers::CTRL | KeyModifiers::SHIFT);
    backend.key(22, true, cs)?; // EVDEV KEY_U = 22
    backend.key(22, false, cs)?;
    for hex_ch in format!("{:x}", ch as u32).chars() {
        if let Some((code, shift)) = ascii_to_evdev(hex_ch) {
            tap_key_with_shift(backend, code, shift)?;
        }
    }
    backend.key(28, true, KeyModifiers::default())?; // EVDEV KEY_ENTER = 28
    backend.key(28, false, KeyModifiers::default())?;
    Ok(())
}

fn is_host_ru_layout() -> bool {
    if let Ok(out) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.input-sources", "mru-sources"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(idx) = s.find("'xkb', '") {
                let rest = &s[idx + 8..];
                if let Some(end) = rest.find('\'') {
                    return rest[..end].starts_with("ru");
                }
            }
        }
    }
    false
}

fn cyrillic_to_evdev(ch: char) -> Option<(u16, bool)> {
    let pair = match ch {
        'й' => (16, false), 'Й' => (16, true),
        'ц' => (17, false), 'Ц' => (17, true),
        'у' => (18, false), 'У' => (18, true),
        'к' => (19, false), 'К' => (19, true),
        'е' => (20, false), 'Е' => (20, true),
        'н' => (21, false), 'Н' => (21, true),
        'г' => (22, false), 'Г' => (22, true),
        'ш' => (23, false), 'Ш' => (23, true),
        'щ' => (24, false), 'Щ' => (24, true),
        'з' => (25, false), 'З' => (25, true),
        'х' => (26, false), 'Х' => (26, true),
        'ъ' => (27, false), 'Ъ' => (27, true),
        'ф' => (30, false), 'Ф' => (30, true),
        'ы' => (31, false), 'Ы' => (31, true),
        'в' => (32, false), 'В' => (32, true),
        'а' => (33, false), 'А' => (33, true),
        'п' => (34, false), 'П' => (34, true),
        'р' => (35, false), 'Р' => (35, true),
        'о' => (36, false), 'О' => (36, true),
        'л' => (37, false), 'Л' => (37, true),
        'д' => (38, false), 'Д' => (38, true),
        'ж' => (39, false), 'Ж' => (39, true),
        'э' => (40, false), 'Э' => (40, true),
        'я' => (44, false), 'Я' => (44, true),
        'ч' => (45, false), 'Ч' => (45, true),
        'с' => (46, false), 'С' => (46, true),
        'м' => (47, false), 'М' => (47, true),
        'и' => (48, false), 'И' => (48, true),
        'т' => (49, false), 'Т' => (49, true),
        'ь' => (50, false), 'Ь' => (50, true),
        'б' => (51, false), 'Б' => (51, true),
        'ю' => (52, false), 'Ю' => (52, true),
        'ё' => (41, false), 'Ё' => (41, true),
        _ => return None,
    };
    Some(pair)
}

fn ascii_to_evdev(ch: char) -> Option<(u16, bool)> {
    let pair = match ch {
        'a'..='z' => {
            let map = [
                30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20,
                22, 47, 17, 45, 21, 44,
            ];
            (map[(ch as usize) - ('a' as usize)], false)
        }
        'A'..='Z' => {
            let map = [
                30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20,
                22, 47, 17, 45, 21, 44,
            ];
            (map[(ch as usize) - ('A' as usize)], true)
        }
        '1'..='9' => ((ch as u16) - ('1' as u16) + 2, false),
        '0' => (11, false),
        ' ' => (57, false),
        '\n' => (28, false),
        '\t' => (15, false),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        '\\' => (43, false),
        '|' => (43, true),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        _ => return None,
    };
    Some(pair)
}

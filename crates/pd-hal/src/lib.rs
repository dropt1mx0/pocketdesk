//! PocketDesk OS Hardware Abstraction Layer (HAL):
//! - Virtual input injection (`/dev/uinput`, `xdg-desktop-portal`, X11 XTEST, Win32 `SendInput`)
//! - Hardware-accelerated low-latency screen capture (`PipeWire`/`VA-API`/`NVENC`/`x264` + `DXGI`)
//! - System telemetry, WakeLock, Wake-on-LAN, volume/brightness/lock/power, and clipboard sync

pub mod annexb;
pub mod sys;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(windows)]
pub mod windows;

use anyhow::Result;
use bytes::Bytes;
use pd_protocol::{InputAction, KeyModifiers, MouseButton};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub struct EncodedVideoFrame {
    pub seq: u32,
    pub is_keyframe: bool,
    pub pts_ms: u32,
    pub annexb_nals: Bytes,
}

pub trait InputBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn move_rel(&self, dx: i16, dy: i16) -> Result<()>;
    fn move_abs(&self, x_norm: u16, y_norm: u16) -> Result<()>;
    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<()>;
    fn scroll(&self, dx: i16, dy: i16) -> Result<()>;
    fn key(&self, evdev_code: u16, pressed: bool, modifiers: KeyModifiers) -> Result<()>;
    fn type_text(&self, text: &str) -> Result<()>;

    fn dispatch(&self, action: &InputAction) -> Result<()> {
        match action {
            InputAction::MouseMoveRel { dx, dy } => self.move_rel(*dx, *dy),
            InputAction::MouseMoveAbs { x_norm, y_norm } => self.move_abs(*x_norm, *y_norm),
            InputAction::MouseButton { button, pressed } => self.mouse_button(*button, *pressed),
            InputAction::Scroll { dx, dy } => self.scroll(*dx, *dy),
            InputAction::Key {
                code,
                pressed,
                modifiers,
            } => self.key(*code, *pressed, *modifiers),
            InputAction::Text { text } => self.type_text(text),
            InputAction::Ping { .. } | InputAction::Pong { .. } => Ok(()),
        }
    }

    fn stats_dispatched(&self) -> u64 {
        0
    }
}

pub trait ScreenCaptureController: Send + Sync {
    fn encoder_name(&self) -> &str;
    fn session_type(&self) -> &str;
    fn resolution(&self) -> (u32, u32);
    fn subscribe_frames(&self) -> broadcast::Receiver<EncodedVideoFrame>;
    fn set_bitrate_kbps(&self, kbps: u32) -> Result<()>;
    fn force_keyframe(&self) -> Result<()>;
}

/// Safe fallback / test input backend when neither kernel uinput nor display portal is active.
pub struct NullInputBackend {
    count: AtomicU64,
}

impl Default for NullInputBackend {
    fn default() -> Self {
        Self {
            count: AtomicU64::new(0),
        }
    }
}

impl InputBackend for NullInputBackend {
    fn backend_name(&self) -> &'static str {
        "headless-null"
    }

    fn move_rel(&self, _dx: i16, _dy: i16) -> Result<()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn move_abs(&self, _x_norm: u16, _y_norm: u16) -> Result<()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn mouse_button(&self, _button: MouseButton, _pressed: bool) -> Result<()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn scroll(&self, _dx: i16, _dy: i16) -> Result<()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn key(&self, _evdev_code: u16, _pressed: bool, _modifiers: KeyModifiers) -> Result<()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn type_text(&self, _text: &str) -> Result<()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn stats_dispatched(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

pub struct HalContext {
    pub input: Arc<dyn InputBackend>,
    pub capture: Arc<dyn ScreenCaptureController>,
    pub session_type: String,
}

pub async fn initialize_hal(prefer_headless_video: bool, allow_portal_prompt: bool) -> HalContext {
    #[cfg(target_os = "linux")]
    {
        linux::initialize_linux_hal(prefer_headless_video, allow_portal_prompt).await
    }
    #[cfg(target_os = "macos")]
    {
        let _ = allow_portal_prompt;
        let (w, h) = macos::display_resolution();
        let input: Arc<dyn InputBackend> = Arc::new(macos::MacOsInputBackend::new());
        let capture: Arc<dyn ScreenCaptureController> = Arc::new(
            annexb::FfmpegScreenCapture::start_platform("macos-aqua", w, h, prefer_headless_video)
                .await,
        );
        HalContext {
            input,
            capture,
            session_type: "macos-aqua".into(),
        }
    }
    #[cfg(windows)]
    {
        let _ = allow_portal_prompt;
        let (w, h) = windows::display_resolution();
        let input: Arc<dyn InputBackend> = Arc::new(windows::Win32InputBackend::new());
        let capture: Arc<dyn ScreenCaptureController> = Arc::new(
            annexb::FfmpegScreenCapture::start_platform(
                "windows-win32",
                w,
                h,
                prefer_headless_video,
            )
            .await,
        );
        HalContext {
            input,
            capture,
            session_type: "windows-win32".into(),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (prefer_headless_video, allow_portal_prompt);
        let input: Arc<dyn InputBackend> = Arc::new(NullInputBackend::default());
        let capture: Arc<dyn ScreenCaptureController> = Arc::new(DummyCapture::new("generic"));
        HalContext {
            input,
            capture,
            session_type: "generic".into(),
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
struct DummyCapture {
    tx: broadcast::Sender<EncodedVideoFrame>,
    session: String,
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl DummyCapture {
    fn new(session: &str) -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            tx,
            session: session.to_string(),
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl ScreenCaptureController for DummyCapture {
    fn encoder_name(&self) -> &str {
        "dxgi-mf-nvenc"
    }
    fn session_type(&self) -> &str {
        &self.session
    }
    fn resolution(&self) -> (u32, u32) {
        (1920, 1080)
    }
    fn subscribe_frames(&self) -> broadcast::Receiver<EncodedVideoFrame> {
        self.tx.subscribe()
    }
    fn set_bitrate_kbps(&self, _kbps: u32) -> Result<()> {
        Ok(())
    }
    fn force_keyframe(&self) -> Result<()> {
        Ok(())
    }
}

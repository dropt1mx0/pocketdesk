pub mod capture;
pub mod input;

use crate::{HalContext, InputBackend, NullInputBackend, ScreenCaptureController};
use std::sync::Arc;
use tracing::{info, warn};

pub fn detect_session_type() -> String {
    if let Ok(t) = std::env::var("XDG_SESSION_TYPE") {
        if !t.is_empty() {
            return t;
        }
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return "wayland".into();
    }
    if std::env::var_os("DISPLAY").is_some() {
        return "x11".into();
    }
    "tty-headless".into()
}

pub async fn initialize_linux_hal(
    prefer_headless_video: bool,
    allow_portal_prompt: bool,
) -> HalContext {
    let session_type = detect_session_type();
    info!(session_type = %session_type, "initializing Linux HAL");

    // 1. Input backend selection: /dev/uinput -> XDG RemoteDesktop portal -> X11 XTEST -> headless-null
    let mut portal_stream: Option<capture::PortalPipeWireSource> = None;

    let input: Arc<dyn InputBackend> = match input::UinputBackend::try_open() {
        Ok(uinput) => {
            info!("input HAL active: /dev/uinput kernel virtual HID");
            Arc::new(uinput)
        }
        Err(uinput_err) => {
            if session_type == "wayland" && allow_portal_prompt {
                info!("requesting Wayland xdg-desktop-portal RemoteDesktop + ScreenCast consent (check laptop screen dialog)");
                match input::PortalSession::connect().await {
                    Ok((portal_input, pw_source)) => {
                        info!("input HAL active: xdg-desktop-portal RemoteDesktop");
                        portal_stream = pw_source;
                        Arc::new(portal_input)
                    }
                    Err(e) => {
                        warn!(uinput = %uinput_err, portal = %e, "falling back from uinput/portal");
                        fallback_x11_or_null()
                    }
                }
            } else {
                warn!(reason = %uinput_err, "kernel /dev/uinput inaccessible; trying user-session fallback");
                fallback_x11_or_null()
            }
        }
    };

    // If uinput succeeded on Wayland and portal capture is allowed, request ScreenCast PipeWire source
    if portal_stream.is_none()
        && session_type == "wayland"
        && allow_portal_prompt
        && !prefer_headless_video
    {
        info!("requesting Wayland xdg-desktop-portal ScreenCast consent (check laptop screen dialog)");
        match capture::request_screencast_portal().await {
            Ok(pw) => portal_stream = Some(pw),
            Err(e) => warn!(error = %e, "Wayland ScreenCast portal unavailable; falling back"),
        }
    }

    let capture: Arc<dyn ScreenCaptureController> = Arc::new(
        capture::GStreamerCapture::start(
            &session_type,
            portal_stream,
            prefer_headless_video,
        )
        .await,
    );

    HalContext {
        input,
        capture,
        session_type,
    }
}

fn fallback_x11_or_null() -> Arc<dyn InputBackend> {
    if std::env::var_os("DISPLAY").is_some() {
        match input::X11InputBackend::try_connect() {
            Ok(x11) => {
                info!("input HAL active: X11 XTEST");
                return Arc::new(x11);
            }
            Err(e) => {
                warn!(error = %e, "X11 XTEST fallback unavailable");
            }
        }
    }
    warn!("input HAL running in headless-null mode (grant uinput group or portal consent for live OS injection)");
    Arc::new(NullInputBackend::default())
}

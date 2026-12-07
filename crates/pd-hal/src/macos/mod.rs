#![cfg(target_os = "macos")]

use anyhow::Result;
use pd_protocol::{KeyModifiers, MouseButton};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::InputBackend;

#[repr(C)]
#[derive(Copy, Clone)]
struct CGPoint {
    x: f64,
    y: f64,
}

type CGEventRef = *mut c_void;
type CGEventSourceRef = *const c_void;
type CGDirectDisplayID = u32;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_MOUSE_EVENT_LEFT_DOWN: u32 = 1;
const K_CG_MOUSE_EVENT_LEFT_UP: u32 = 2;
const K_CG_MOUSE_EVENT_RIGHT_DOWN: u32 = 3;
const K_CG_MOUSE_EVENT_RIGHT_UP: u32 = 4;
const K_CG_MOUSE_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_MOUSE_EVENT_OTHER_DOWN: u32 = 25;
const K_CG_MOUSE_EVENT_OTHER_UP: u32 = 26;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayPixelsHigh(display: CGDirectDisplayID) -> usize;
    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

pub fn display_resolution() -> (u32, u32) {
    unsafe {
        let id = CGMainDisplayID();
        let w = CGDisplayPixelsWide(id) as u32;
        let h = CGDisplayPixelsHigh(id) as u32;
        (w.max(640), h.max(360))
    }
}

fn current_cursor_pos() -> CGPoint {
    unsafe {
        let ev = CGEventCreate(std::ptr::null());
        if ev.is_null() {
            return CGPoint { x: 0.0, y: 0.0 };
        }
        let pt = CGEventGetLocation(ev);
        CFRelease(ev);
        pt
    }
}

pub struct MacOsInputBackend {
    count: AtomicU64,
}

impl MacOsInputBackend {
    pub fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
        }
    }
}

impl InputBackend for MacOsInputBackend {
    fn backend_name(&self) -> &'static str {
        "macos-coregraphics"
    }

    fn move_rel(&self, dx: i16, dy: i16) -> Result<()> {
        let (w, h) = display_resolution();
        let cur = current_cursor_pos();
        let nx = (cur.x + f64::from(dx)).clamp(0.0, f64::from(w.saturating_sub(1)));
        let ny = (cur.y + f64::from(dy)).clamp(0.0, f64::from(h.saturating_sub(1)));
        unsafe {
            let ev = CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_MOUSE_EVENT_MOUSE_MOVED,
                CGPoint { x: nx, y: ny },
                K_CG_MOUSE_BUTTON_LEFT,
            );
            if !ev.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn move_abs(&self, x_norm: u16, y_norm: u16) -> Result<()> {
        let (w, h) = display_resolution();
        let nx = (f64::from(x_norm) / 65535.0) * f64::from(w.saturating_sub(1));
        let ny = (f64::from(y_norm) / 65535.0) * f64::from(h.saturating_sub(1));
        unsafe {
            let ev = CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_MOUSE_EVENT_MOUSE_MOVED,
                CGPoint { x: nx, y: ny },
                K_CG_MOUSE_BUTTON_LEFT,
            );
            if !ev.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<()> {
        let (ev_type, cg_btn) = match (button, pressed) {
            (MouseButton::Left, true) => (K_CG_MOUSE_EVENT_LEFT_DOWN, K_CG_MOUSE_BUTTON_LEFT),
            (MouseButton::Left, false) => (K_CG_MOUSE_EVENT_LEFT_UP, K_CG_MOUSE_BUTTON_LEFT),
            (MouseButton::Right, true) => (K_CG_MOUSE_EVENT_RIGHT_DOWN, K_CG_MOUSE_BUTTON_RIGHT),
            (MouseButton::Right, false) => (K_CG_MOUSE_EVENT_RIGHT_UP, K_CG_MOUSE_BUTTON_RIGHT),
            (MouseButton::Middle, true) => (K_CG_MOUSE_EVENT_OTHER_DOWN, K_CG_MOUSE_BUTTON_CENTER),
            (MouseButton::Middle, false) => (K_CG_MOUSE_EVENT_OTHER_UP, K_CG_MOUSE_BUTTON_CENTER),
            _ => return Ok(()),
        };
        let pos = current_cursor_pos();
        unsafe {
            let ev = CGEventCreateMouseEvent(std::ptr::null(), ev_type, pos, cg_btn);
            if !ev.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn scroll(&self, dx: i16, dy: i16) -> Result<()> {
        unsafe {
            let ev = CGEventCreateScrollWheelEvent(
                std::ptr::null(),
                K_CG_SCROLL_EVENT_UNIT_PIXEL,
                2,
                i32::from(-dy) * 16,
                i32::from(-dx) * 16,
            );
            if !ev.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn key(&self, evdev_code: u16, pressed: bool, modifiers: KeyModifiers) -> Result<()> {
        let Some(vk) = evdev_to_macos_vk(evdev_code) else {
            return Ok(());
        };
        let mut flags = 0u64;
        if modifiers.has(KeyModifiers::CTRL) {
            flags |= K_CG_EVENT_FLAG_MASK_CONTROL;
        }
        if modifiers.has(KeyModifiers::ALT) {
            flags |= K_CG_EVENT_FLAG_MASK_ALTERNATE;
        }
        if modifiers.has(KeyModifiers::SHIFT) {
            flags |= K_CG_EVENT_FLAG_MASK_SHIFT;
        }
        if modifiers.has(KeyModifiers::SUPER) {
            flags |= K_CG_EVENT_FLAG_MASK_COMMAND;
        }

        unsafe {
            let ev = CGEventCreateKeyboardEvent(std::ptr::null(), vk, pressed);
            if !ev.is_null() {
                if flags != 0 {
                    CGEventSetFlags(ev, flags);
                }
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<()> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        for chunk in utf16.chunks(16) {
            unsafe {
                let down = CGEventCreateKeyboardEvent(std::ptr::null(), 0, true);
                if !down.is_null() {
                    CGEventKeyboardSetUnicodeString(down, chunk.len(), chunk.as_ptr());
                    CGEventPost(K_CG_HID_EVENT_TAP, down);
                    CFRelease(down);
                }
                let up = CGEventCreateKeyboardEvent(std::ptr::null(), 0, false);
                if !up.is_null() {
                    CGEventKeyboardSetUnicodeString(up, chunk.len(), chunk.as_ptr());
                    CGEventPost(K_CG_HID_EVENT_TAP, up);
                    CFRelease(up);
                }
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn stats_dispatched(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

fn evdev_to_macos_vk(code: u16) -> Option<u16> {
    let vk = match code {
        1 => 0x35,   // ESC
        2 => 0x12,   // 1
        3 => 0x13,   // 2
        4 => 0x14,   // 3
        5 => 0x15,   // 4
        6 => 0x17,   // 5
        7 => 0x16,   // 6
        8 => 0x1A,   // 7
        9 => 0x1C,   // 8
        10 => 0x19,  // 9
        11 => 0x1D,  // 0
        12 => 0x1B,  // -
        13 => 0x18,  // =
        14 => 0x33,  // BACKSPACE
        15 => 0x30,  // TAB
        16 => 0x0C,  // Q
        17 => 0x0D,  // W
        18 => 0x0E,  // E
        19 => 0x0F,  // R
        20 => 0x11,  // T
        21 => 0x10,  // Y
        22 => 0x20,  // U
        23 => 0x22,  // I
        24 => 0x1F,  // O
        25 => 0x23,  // P
        26 => 0x21,  // [
        27 => 0x1E,  // ]
        28 => 0x24,  // ENTER
        29 => 0x3B,  // LEFTCTRL
        30 => 0x00,  // A
        31 => 0x01,  // S
        32 => 0x02,  // D
        33 => 0x03,  // F
        34 => 0x05,  // G
        35 => 0x04,  // H
        36 => 0x26,  // J
        37 => 0x28,  // K
        38 => 0x25,  // L
        39 => 0x29,  // ;
        40 => 0x27,  // '
        41 => 0x32,  // `
        42 => 0x38,  // LEFTSHIFT
        43 => 0x2A,  // backslash
        44 => 0x06,  // Z
        45 => 0x07,  // X
        46 => 0x08,  // C
        47 => 0x09,  // V
        48 => 0x0B,  // B
        49 => 0x2D,  // N
        50 => 0x2E,  // M
        51 => 0x2B,  // ,
        52 => 0x2F,  // .
        53 => 0x2C,  // /
        56 => 0x3A,  // LEFTALT (Option)
        57 => 0x31,  // SPACE
        59 => 0x7A,  // F1
        60 => 0x78,  // F2
        61 => 0x63,  // F3
        62 => 0x76,  // F4
        63 => 0x60,  // F5
        64 => 0x61,  // F6
        65 => 0x62,  // F7
        66 => 0x64,  // F8
        67 => 0x65,  // F9
        68 => 0x6D,  // F10
        87 => 0x67,  // F11
        88 => 0x6F,  // F12
        102 => 0x73, // HOME
        103 => 0x7E, // UP
        104 => 0x74, // PAGEUP
        105 => 0x7B, // LEFT
        106 => 0x7C, // RIGHT
        107 => 0x77, // END
        108 => 0x7D, // DOWN
        109 => 0x79, // PAGEDOWN
        111 => 0x75, // FORWARD DELETE
        125 => 0x37, // LEFTMETA (Command)
        _ => return None,
    };
    Some(vk)
}

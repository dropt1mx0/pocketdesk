#![cfg(windows)]

use anyhow::Result;
use pd_protocol::{KeyModifiers, MouseButton};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, GetSystemPowerStatus,
    SYSTEM_POWER_STATUS, SetThreadExecutionState,
};
use windows::Win32::System::Shutdown::{
    EWX_POWEROFF, EWX_REBOOT, ExitWindowsEx, SHTDN_REASON_MAJOR_APPLICATION,
};
use windows::Win32::System::StationsAndDesktops::LockWorkStation;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

use crate::InputBackend;

pub fn display_resolution() -> (u32, u32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(640) as u32;
        let h = GetSystemMetrics(SM_CYSCREEN).max(360) as u32;
        (w, h)
    }
}

pub struct Win32InputBackend {
    count: AtomicU64,
}

impl Win32InputBackend {
    pub fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
        }
    }
}

impl InputBackend for Win32InputBackend {
    fn backend_name(&self) -> &'static str {
        "win32-sendinput"
    }

    fn move_rel(&self, dx: i16, dy: i16) -> Result<()> {
        send_mouse(MOUSEINPUT {
            dx: i32::from(dx),
            dy: i32::from(dy),
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn move_abs(&self, x_norm: u16, y_norm: u16) -> Result<()> {
        send_mouse(MOUSEINPUT {
            dx: i32::from(x_norm),
            dy: i32::from(y_norm),
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<()> {
        let flags = match (button, pressed) {
            (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            _ => return Ok(()),
        };
        send_mouse(MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn scroll(&self, dx: i16, dy: i16) -> Result<()> {
        if dy != 0 {
            send_mouse(MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: i32::from(-dy) * 120,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            })?;
        }
        if dx != 0 {
            send_mouse(MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: i32::from(dx) * 120,
                dwFlags: MOUSEEVENTF_HWHEEL,
                time: 0,
                dwExtraInfo: 0,
            })?;
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn key(&self, evdev_code: u16, pressed: bool, modifiers: KeyModifiers) -> Result<()> {
        let mut seq = Vec::with_capacity(6);
        if pressed && modifiers.0 != 0 {
            if modifiers.has(KeyModifiers::CTRL) {
                seq.push(vk_input(VK_CONTROL.0, true));
            }
            if modifiers.has(KeyModifiers::ALT) {
                seq.push(vk_input(VK_MENU.0, true));
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                seq.push(vk_input(VK_SHIFT.0, true));
            }
            if modifiers.has(KeyModifiers::SUPER) {
                seq.push(vk_input(VK_LWIN.0, true));
            }
        }

        if evdev_code == 125 {
            seq.push(vk_input(VK_LWIN.0, pressed));
        } else {
            let (scan, ext) = evdev_to_win_scan(evdev_code);
            let mut flags = if pressed {
                KEYEVENTF_SCANCODE
            } else {
                KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
            };
            if ext {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            seq.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: Default::default(),
                        wScan: scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }

        if !pressed && modifiers.0 != 0 {
            if modifiers.has(KeyModifiers::SUPER) {
                seq.push(vk_input(VK_LWIN.0, false));
            }
            if modifiers.has(KeyModifiers::SHIFT) {
                seq.push(vk_input(VK_SHIFT.0, false));
            }
            if modifiers.has(KeyModifiers::ALT) {
                seq.push(vk_input(VK_MENU.0, false));
            }
            if modifiers.has(KeyModifiers::CTRL) {
                seq.push(vk_input(VK_CONTROL.0, false));
            }
        }

        unsafe {
            SendInput(&seq, std::mem::size_of::<INPUT>() as i32);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<()> {
        for ch in text.encode_utf16() {
            let down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: Default::default(),
                        wScan: ch,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: Default::default(),
                        wScan: ch,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe {
                SendInput(&[down, up], std::mem::size_of::<INPUT>() as i32);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn stats_dispatched(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

fn vk_input(vk: u16, pressed: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if pressed { Default::default() } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn evdev_to_win_scan(code: u16) -> (u16, bool) {
    match code {
        102 => (0x47, true), // HOME
        103 => (0x48, true), // UP
        104 => (0x49, true), // PAGEUP
        105 => (0x4B, true), // LEFT
        106 => (0x4D, true), // RIGHT
        107 => (0x4F, true), // END
        108 => (0x50, true), // DOWN
        109 => (0x51, true), // PAGEDOWN
        111 => (0x53, true), // DELETE
        other => (other, false), // Standard Set-1 scancodes match evdev 1..88
    }
}

pub fn read_battery_status() -> (Option<f32>, Option<bool>) {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_ok() {
            let pct = if status.BatteryLifePercent <= 100 {
                Some(f32::from(status.BatteryLifePercent))
            } else {
                None
            };
            let charging = match status.ACLineStatus {
                1 => Some(true),
                0 => Some(false),
                _ => None,
            };
            return (pct, charging);
        }
    }
    (None, None)
}

pub fn read_keyboard_layout() -> Option<String> {
    let hkl = unsafe { GetKeyboardLayout(0) };
    let lang_id = (hkl.0 as usize) & 0x03FF;
    let code = match lang_id {
        0x09 => "US",
        0x19 => "RU",
        0x22 => "UA",
        0x07 => "DE",
        0x0C => "FR",
        0x0A => "ES",
        0x15 => "PL",
        _ => return None,
    };
    Some(code.to_string())
}

fn send_mouse(mi: MOUSEINPUT) -> Result<()> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

pub fn set_wakelock(enabled: bool) -> Result<()> {
    unsafe {
        if enabled {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        } else {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
    Ok(())
}

pub fn lock_workstation() -> Result<()> {
    unsafe { LockWorkStation()? };
    Ok(())
}

pub fn reboot_system() -> Result<()> {
    unsafe { ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_MAJOR_APPLICATION)? };
    Ok(())
}

pub fn shutdown_system() -> Result<()> {
    unsafe { ExitWindowsEx(EWX_POWEROFF, SHTDN_REASON_MAJOR_APPLICATION)? };
    Ok(())
}

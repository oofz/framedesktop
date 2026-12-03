//! Inject mouse move, left click, right click, and wheel into the Windows desktop.

use anyhow::Result;
use framedesktop_protocol::{
    Button, InputState, MouseMove, Wheel, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

#[derive(Clone, Copy, Debug)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    /// Encoded frame size. The client sends pixels in this space.
    pub width: u32,
    pub height: u32,
    /// Desktop pixels of the captured monitor.
    pub source_width: u32,
    pub source_height: u32,
}

pub fn apply_mouse(monitor: MonitorRect, mouse: &MouseMove) -> Result<()> {
    let (desktop_x, desktop_y) = desktop_point(monitor, mouse);
    send_mouse(
        abs_point(desktop_x, desktop_y),
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

pub fn desktop_point(monitor: MonitorRect, mouse: &MouseMove) -> (i32, i32) {
    let max_x = monitor.width.saturating_sub(1).max(1) as i32;
    let max_y = monitor.height.saturating_sub(1).max(1) as i32;
    let x = mouse.x.clamp(0, max_x);
    let y = mouse.y.clamp(0, max_y);
    let desktop_x = monitor.left + x * monitor.source_width as i32 / monitor.width.max(1) as i32;
    let desktop_y = monitor.top + y * monitor.source_height as i32 / monitor.height.max(1) as i32;
    (desktop_x, desktop_y)
}

pub fn apply_button(button: &Button) -> Result<()> {
    let flags = match (button.button, button.down) {
        (BUTTON_LEFT, true) => MOUSEEVENTF_LEFTDOWN,
        (BUTTON_LEFT, false) => MOUSEEVENTF_LEFTUP,
        (BUTTON_RIGHT, true) => MOUSEEVENTF_RIGHTDOWN,
        (BUTTON_RIGHT, false) => MOUSEEVENTF_RIGHTUP,
        (BUTTON_MIDDLE, true) => MOUSEEVENTF_MIDDLEDOWN,
        (BUTTON_MIDDLE, false) => MOUSEEVENTF_MIDDLEUP,
        _ => return Ok(()),
    };
    send_mouse(None, 0, flags)
}

pub fn apply_wheel(wheel: &Wheel) -> Result<()> {
    if wheel.delta != 0 {
        send_mouse(None, wheel.delta as i32, MOUSEEVENTF_WHEEL)?;
    }
    if wheel.h_delta != 0 {
        send_mouse(None, wheel.h_delta as i32, MOUSEEVENTF_HWHEEL)?;
    }
    Ok(())
}

/// Full-state input (H3/H4): position, complete button set, both wheels,
/// and the set of held virtual keys. `previous` is what was applied last,
/// so transitions are generated from state diffs and a lost packet cannot
/// leave anything held down.
pub fn apply_input(monitor: MonitorRect, input: &InputState, previous: &mut InputState) -> Result<()> {
    apply_mouse(monitor, &MouseMove { x: input.x, y: input.y })?;
    for (bit, down_flag, up_flag) in [
        (BUTTON_LEFT, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        (BUTTON_RIGHT, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        (BUTTON_MIDDLE, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    ] {
        let now = input.buttons & bit != 0;
        let was = previous.buttons & bit != 0;
        if now != was {
            send_mouse(None, 0, if now { down_flag } else { up_flag })?;
        }
    }
    if input.wheel_v != 0 {
        send_mouse(None, input.wheel_v as i32, MOUSEEVENTF_WHEEL)?;
    }
    if input.wheel_h != 0 {
        send_mouse(None, input.wheel_h as i32, MOUSEEVENTF_HWHEEL)?;
    }
    for vk in previous.keys.iter().filter(|vk| !input.keys.contains(vk)) {
        send_key(*vk, false)?;
    }
    for vk in input.keys.iter().filter(|vk| !previous.keys.contains(vk)) {
        send_key(*vk, true)?;
    }
    *previous = input.clone();
    Ok(())
}

/// Keys that share a scan code with a numpad or left-hand key and differ
/// only by the E0 prefix. Without the extended flag, a scan-code Left
/// arrow arrives as numpad 4 and Win as nothing.
const EXTENDED_VKS: [u8; 17] = [
    0x21, 0x22, 0x23, 0x24, // Page Up, Page Down, End, Home
    0x25, 0x26, 0x27, 0x28, // arrows
    0x2D, 0x2E, // Insert, Delete
    0x5B, 0x5C, 0x5D, // left and right Win, Menu
    0xA3, 0xA5, // right Ctrl, right Alt
    0x6F, 0x90, // numpad divide, Num Lock
];

/// Scan code and extended flag from `MapVirtualKeyW(.., MAPVK_VK_TO_VSC_EX)`.
fn scan_for(vk: u8, mapped_ex: u32) -> (u16, bool) {
    let extended = EXTENDED_VKS.contains(&vk) || matches!(mapped_ex >> 8, 0xE0 | 0xE1);
    ((mapped_ex & 0xFF) as u16, extended)
}

/// Inject one virtual key by scan code (layout-correct, H4).
pub fn send_key(vk: u8, down: bool) -> Result<()> {
    let mapped = unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(u32::from(vk), windows::Win32::UI::Input::KeyboardAndMouse::MAPVK_VK_TO_VSC_EX)
    };
    let (scan, extended) = scan_for(vk, mapped);
    let mut flags = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(u16::from(vk)),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        anyhow::bail!("SendInput key failed");
    }
    Ok(())
}

/// Type Unicode text (keyboard panel text entry, H4).
pub fn send_text(text: &str) -> Result<()> {
    let mut inputs = Vec::new();
    for unit in text.encode_utf16() {
        for up in [false, true] {
            let mut flags = KEYEVENTF_UNICODE;
            if up {
                flags |= KEYEVENTF_KEYUP;
            }
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
    }
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        anyhow::bail!("SendInput text failed");
    }
    Ok(())
}

/// Tap a shortcut chord, e.g. Ctrl+C or Alt+Tab (H4).
pub fn send_chord(vks: &[u8]) -> Result<()> {
    for vk in vks {
        send_key(*vk, true)?;
    }
    for vk in vks.iter().rev() {
        send_key(*vk, false)?;
    }
    Ok(())
}

fn abs_point(x: i32, y: i32) -> Option<(i32, i32)> {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
    let ax = ((x - vx) as i64 * 65535 / (vw as i64 - 1).max(1)) as i32;
    let ay = ((y - vy) as i64 * 65535 / (vh as i64 - 1).max(1)) as i32;
    Some((ax, ay))
}

fn send_mouse(abs: Option<(i32, i32)>, data: i32, flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS) -> Result<()> {
    let (dx, dy) = abs.unwrap_or((0, 0));
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        anyhow::bail!("SendInput failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_win_and_nav_keys_are_sent_extended() {
        for vk in [0x25u8, 0x26, 0x27, 0x28, 0x5B, 0x2E, 0x24, 0x23, 0x21, 0x22, 0x2D] {
            let mapped = unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(u32::from(vk), windows::Win32::UI::Input::KeyboardAndMouse::MAPVK_VK_TO_VSC_EX)
            };
            let (scan, extended) = scan_for(vk, mapped);
            assert!(extended, "vk {vk:#04x}");
            assert!(scan != 0, "vk {vk:#04x} has a scan code");
        }
        assert_eq!(scan_for(0x41, 0x1E), (0x1E, false), "A is a plain key");
        assert_eq!(scan_for(0x10, 0x2A), (0x2A, false), "left Shift is a plain key");
        assert_eq!(scan_for(0x0D, 0xE01C), (0x1C, true), "an E0 mapping is extended");
    }
}

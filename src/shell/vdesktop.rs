//! Virtual desktop inspection and switching (P2, behind `Kind::VirtualDesktops`).
//! Reads `VirtualDesktopIDs` and `CurrentVirtualDesktop` from Explorer's documented-layout
//! registry key (`HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops`)
//! and switches desktops via standard Win+Ctrl+Left/Right shortcuts (never calling
//! undocumented build-specific COM vtables).

use windows::core::{w, HSTRING};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_SZ};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LEFT, VK_LWIN,
    VK_RIGHT, VK_TAB,
};

const VD_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopInfo {
    /// 0-based active desktop index.
    pub current: usize,
    pub count: usize,
    pub names: Vec<String>,
}

impl Default for DesktopInfo {
    fn default() -> Self {
        DesktopInfo { current: 0, count: 1, names: vec!["Desktop 1".to_string()] }
    }
}

pub fn parse_guids(bytes: &[u8]) -> Vec<[u8; 16]> {
    bytes.chunks_exact(16).map(|c| c.try_into().unwrap()).collect()
}

pub fn format_guid(g: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let d2 = u16::from_le_bytes([g[4], g[5]]);
    let d3 = u16::from_le_bytes([g[6], g[7]]);
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        d1, d2, d3, g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

pub fn active_index(ids: &[[u8; 16]], cur: Option<&[u8; 16]>) -> usize {
    cur.and_then(|c| ids.iter().position(|id| id == c)).unwrap_or(0)
}

pub fn step_delta(current: usize, target: usize) -> i32 {
    target as i32 - current as i32
}

fn reg_binary(subkey: &str, value: &str) -> Option<Vec<u8>> {
    let k = HSTRING::from(subkey);
    let v = HSTRING::from(value);
    let mut size = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &k, &v, RRF_RT_REG_BINARY, None, None, Some(&mut size)).ok().ok()?;
        if size == 0 || size > 16 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        RegGetValueW(HKEY_CURRENT_USER, &k, &v, RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size))
            .ok()
            .ok()?;
        buf.truncate(size as usize);
        Some(buf)
    }
}

fn reg_string(subkey: &str, value: &str) -> Option<String> {
    let k = HSTRING::from(subkey);
    let v = HSTRING::from(value);
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &k, &v, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size))
            .ok()
            .ok()?;
    }
    let n = (size as usize / 2).saturating_sub(1).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub fn query() -> DesktopInfo {
    let ids = reg_binary(VD_KEY, "VirtualDesktopIDs").map(|b| parse_guids(&b)).unwrap_or_default();
    if ids.is_empty() {
        return DesktopInfo::default();
    }
    let cur = reg_binary(VD_KEY, "CurrentVirtualDesktop").and_then(|b| (b.len() == 16).then(|| b[..16].try_into().unwrap()));
    let current = active_index(&ids, cur.as_ref());
    let names = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let sub = format!("{VD_KEY}\\Desktops\\{}", format_guid(id));
            reg_string(&sub, "Name").unwrap_or_else(|| format!("Desktop {}", i + 1))
        })
        .collect();
    DesktopInfo { current, count: ids.len(), names }
}

fn send_chord(keys: &[VIRTUAL_KEY]) {
    let ev = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                ..Default::default()
            },
        },
    };
    let mut inputs: Vec<INPUT> = keys.iter().map(|k| ev(*k, false)).collect();
    inputs.extend(keys.iter().rev().map(|k| ev(*k, true)));
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn switch_by(delta: i32) {
    if delta == 0 {
        return;
    }
    let arrow = if delta > 0 { VK_RIGHT } else { VK_LEFT };
    for _ in 0..delta.abs().min(16) {
        send_chord(&[VK_CONTROL, VK_LWIN, arrow]);
    }
}

pub fn switch_to(current: usize, target: usize) {
    switch_by(step_delta(current, target));
}

pub fn new_desktop() {
    send_chord(&[VK_CONTROL, VK_LWIN, VIRTUAL_KEY(b'D' as u16)]);
}

pub fn task_view() {
    send_chord(&[VK_LWIN, VK_TAB]);
}

/// Touch-free check so `w!` isn't flagged unused if unneeded.
#[allow(dead_code)]
fn _unused_check() {
    let _ = w!("VirtualDesktopIDs");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_guids_and_active_index() {
        let g1 = [0x11u8; 16];
        let g2 = [0x22u8; 16];
        let mut raw = Vec::new();
        raw.extend_from_slice(&g1);
        raw.extend_from_slice(&g2);
        let parsed = parse_guids(&raw);
        assert_eq!(parsed, vec![g1, g2]);
        assert_eq!(active_index(&parsed, Some(&g2)), 1);
        assert_eq!(active_index(&parsed, None), 0);
        assert_eq!(step_delta(0, 2), 2);
        assert_eq!(step_delta(2, 0), -2);
    }

    #[test]
    fn formats_guid_mixed_endian() {
        let mut g = [0u8; 16];
        g[0..4].copy_from_slice(&0x12345678u32.to_le_bytes());
        g[4..6].copy_from_slice(&0x9ABCu16.to_le_bytes());
        g[6..8].copy_from_slice(&0xDEF0u16.to_le_bytes());
        g[8..16].copy_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]);
        assert_eq!(format_guid(&g), "{12345678-9ABC-DEF0-0123-456789ABCDEF}");
    }
}

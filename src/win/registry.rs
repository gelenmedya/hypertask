//! Reading single registry values. Only background threads call these (the look watcher, the hardware reader),
//! never the UI thread.

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_BINARY,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::HSTRING;

fn read(root: HKEY, subkey: &str, value: &str, flags: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (subkey, value) = (HSTRING::from(subkey), HSTRING::from(value));
    let mut len = 0u32;
    // SAFETY: the strings outlive the calls; the first call only asks for the size, the second writes at most `len`
    // bytes into a buffer of exactly that size.
    unsafe {
        RegGetValueW(root, &subkey, &value, flags, None, None, Some(&mut len))
            .ok()
            .ok()?;
        let mut buf = vec![0u8; len as usize];
        RegGetValueW(
            root,
            &subkey,
            &value,
            flags,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
        .ok()
        .ok()?;
        buf.truncate(len as usize);
        Some(buf)
    }
}

fn utf16(raw: &[u8]) -> String {
    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&c| c != 0)
        .collect();
    String::from_utf16_lossy(&wide)
}

/// The effective shell association, including the current user's overrides.
pub(super) fn class_string(subkey: &str, value: &str) -> Option<String> {
    read(windows::Win32::System::Registry::HKEY_CLASSES_ROOT, subkey, value, RRF_RT_REG_SZ).map(|raw| utf16(&raw))
}

/// A text value under HKEY_LOCAL_MACHINE.
pub fn hklm_string(subkey: &str, value: &str) -> Option<String> {
    read(HKEY_LOCAL_MACHINE, subkey, value, RRF_RT_REG_SZ).map(|raw| utf16(&raw))
}

/// A number under HKEY_LOCAL_MACHINE.
pub fn hklm_dword(subkey: &str, value: &str) -> Option<u32> {
    let raw = read(HKEY_LOCAL_MACHINE, subkey, value, RRF_RT_REG_DWORD)?;
    Some(u32::from_le_bytes(raw.get(..4)?.try_into().ok()?))
}

/// Windows' accent palette (Settings → Personalization → Colors): 8 RGBA quadruples.
pub fn accent_palette() -> Option<Vec<u8>> {
    read(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent",
        "AccentPalette",
        RRF_RT_REG_BINARY,
    )
}

/// The Windows build number as text, e.g. "19045".
pub fn build_number() -> Option<String> {
    let raw = read(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
        RRF_RT_REG_SZ,
    )?;
    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&c| c != 0)
        .collect();
    Some(String::from_utf16_lossy(&wide))
}

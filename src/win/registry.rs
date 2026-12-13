//! Reading single registry values. Only background threads call these (the look watcher, the hardware reader),
//! never the UI thread.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, KEY_WOW64_64KEY,
    REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
    RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW,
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

/// A text value under HKEY_LOCAL_MACHINE.
pub fn hklm_string(subkey: &str, value: &str) -> Option<String> {
    read(HKEY_LOCAL_MACHINE, subkey, value, RRF_RT_REG_SZ).map(|raw| utf16(&raw))
}

/// Writes a string (`REG_SZ`) value under HKEY_LOCAL_MACHINE (64-bit view), creating the key if needed.
pub fn hklm_set_string(subkey: &str, value: &str, data: &str) -> Result<(), String> {
    let subkey = HSTRING::from(subkey);
    let value = HSTRING::from(value);
    let bytes: Vec<u8> = data
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut hkey = HKEY::default();
    // SAFETY: `subkey` and `value` outlive the calls; `bytes` is valid UTF-16LE with trailing NUL.
    unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &subkey,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            None,
            &mut hkey,
            None,
        )
        .ok()
        .map_err(|e| e.to_string())?;
        let res = RegSetValueExW(hkey, &value, None, REG_SZ, Some(&bytes));
        let _ = RegCloseKey(hkey);
        res.ok().map_err(|e| e.to_string())
    }
}

/// Removes a value under HKEY_LOCAL_MACHINE (64-bit view). Missing keys or values succeed.
pub fn hklm_delete_value(subkey: &str, value: &str) -> Result<(), String> {
    let subkey = HSTRING::from(subkey);
    let value = HSTRING::from(value);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey` and `value` outlive the calls; `hkey` is closed before returning.
    unsafe {
        let open = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            &subkey,
            None,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut hkey,
        );
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        open.ok().map_err(|e| e.to_string())?;
        let del = RegDeleteValueW(hkey, &value);
        let _ = RegCloseKey(hkey);
        if del == ERROR_SUCCESS || del == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            del.ok().map_err(|e| e.to_string())
        }
    }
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

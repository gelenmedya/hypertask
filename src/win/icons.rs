//! Executable icons as BGRA pixels.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Shell::{
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW,
};
use windows::core::PCWSTR;

pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// The icon to show for an executable: its own first icon, or the shell's icon for the file
/// (the generic application icon for programs without one).
///
/// Only files on local fixed drives are opened. Any process can run from a network share or a
/// device path; reading such a file would authenticate to that share (leaking the user's NTLM
/// hash) and, when HyperTask is elevated, parse an untrusted file with admin rights. Those, and
/// relative names such as `app.exe`, get the generic icon for the extension without touching
/// any file.
pub fn icon_for(path: &Path, px: u32) -> Option<Bgra> {
    if is_local_fixed(path) {
        // a program whose file is gone (deleted while it runs) or unreadable still gets the generic icon
        exe_icon(path, px)
            .or_else(|| shell_icon(path, false))
            .or_else(|| shell_icon(Path::new("app.exe"), true))
    } else {
        shell_icon(Path::new("app.exe"), true)
    }
}

/// `X:\...` on a drive Windows reports as fixed. UNC, `\\?\`, `\\.\` and redirected drives
/// (mapped network, removable, optical) are not.
pub(super) fn is_local_fixed(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    const DRIVE_FIXED: u32 = 3;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    if !path.is_absolute() {
        return false;
    }
    let root: Vec<u16> = format!("{}:\\", letter as char)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        windows::Win32::Storage::FileSystem::GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED
    }
}

fn shell_icon(path: &Path, by_extension: bool) -> Option<Bgra> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut info = SHFILEINFOW::default();
    let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
    if by_extension {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    let got = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if got == 0 || info.hIcon.is_invalid() {
        return None;
    }
    let r = hicon_to_bgra(info.hIcon);
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }
    r
}

/// The first icon of an executable at the size closest to `px`.
pub fn exe_icon(path: &Path, px: u32) -> Option<Bgra> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let mut buf = [0u16; 260];
    if wide.len() >= buf.len() {
        return None;
    }
    buf[..wide.len()].copy_from_slice(&wide);
    let mut icons = [HICON::default()];
    let got =
        unsafe { PrivateExtractIconsW(&buf, 0, px as i32, px as i32, Some(&mut icons), None, 0) };
    if got == 0 || got == u32::MAX || icons[0].is_invalid() {
        return None;
    }
    let r = hicon_to_bgra(icons[0]);
    unsafe {
        let _ = DestroyIcon(icons[0]);
    }
    r
}

fn hicon_to_bgra(icon: HICON) -> Option<Bgra> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(icon, &mut ii).ok()?;
        let free = |ii: &ICONINFO| {
            if !ii.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
            }
            if !ii.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
            }
        };
        if ii.hbmColor.is_invalid() {
            free(&ii); // monochrome icon: not worth drawing
            return None;
        }
        let mut bm = BITMAP::default();
        let got = GetObjectW(
            HGDIOBJ(ii.hbmColor.0),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        );
        if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 || bm.bmWidth > 256 || bm.bmHeight > 256
        {
            free(&ii);
            return None;
        }
        let (w, h) = (bm.bmWidth as u32, bm.bmHeight as u32);
        let read = |bmp: HBITMAP| -> Option<Vec<u8>> {
            let mut data = vec![0u8; (w * h * 4) as usize];
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = GetDC(None);
            let lines = GetDIBits(
                dc,
                bmp,
                0,
                h,
                Some(data.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, dc);
            (lines as u32 == h).then_some(data)
        };
        let color = read(ii.hbmColor);
        let mask = if ii.hbmMask.is_invalid() {
            None
        } else {
            read(ii.hbmMask)
        };
        free(&ii);
        let mut data = color?;
        if data.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
            // no alpha channel: opaque where the mask is black
            for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let opaque = mask.as_ref().is_none_or(|m| m[i * 4] == 0);
                p[3] = if opaque { 255 } else { 0 };
            }
        }
        Some(Bgra {
            width: w,
            height: h,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notepad_has_an_icon_with_alpha() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let icon = exe_icon(&Path::new(&windir).join("System32\\notepad.exe"), 32).expect("icon");
        assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        assert!(icon.data.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
    }

    #[test]
    fn a_program_without_its_own_icon_gets_the_generic_one() {
        // SHGetFileInfo needs COM on its thread, as the icon worker sets it up (icons.rs); without it the generic
        // icon was found only sometimes (it failed on the CI runner every time)
        let _com = unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED)
        };
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let host = Path::new(&windir).join(r"System32\ApplicationFrameHost.exe");
        assert!(
            exe_icon(&host, 32).is_none(),
            "precondition: no icon resource"
        );
        assert!(icon_for(&host, 32).is_some());
        // a program file that no longer exists (the CI runner's image has no ApplicationFrameHost.exe)
        assert!(icon_for(Path::new(r"C:\Windows\System32\rf-no-such-program.exe"), 32).is_some());
        assert!(icon_for(Path::new("app.exe"), 32).is_some());
    }

    #[test]
    fn a_missing_file_has_no_icon() {
        assert!(exe_icon(Path::new("C:\\does-not-exist\\nothing.exe"), 32).is_none());
    }

    #[test]
    fn only_local_fixed_drive_paths_are_opened() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        assert!(is_local_fixed(
            &Path::new(&windir).join(r"System32\notepad.exe")
        ));
        for p in [
            r"\\attacker\share\evil.exe",
            r"\\?\UNC\attacker\share\evil.exe",
            r"\\.\PhysicalDrive0",
            r"\\?\C:\Windows\notepad.exe",
            r"C:relative.exe",
            "app.exe",
        ] {
            assert!(!is_local_fixed(Path::new(p)), "{p} must not be opened");
        }
        // A share still gets an icon, just the generic one, without touching the file.
        assert!(icon_for(Path::new(r"\\attacker\share\evil.exe"), 32).is_some());
    }
}

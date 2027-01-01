//! What Windows' Task Manager uses to show processes as applications: the program's own name from its version
//! resource ("Google Chrome" for chrome.exe), whether a process has a window on the taskbar, and whether it is a part
//! of Windows. All of it is read without administrator rights, on the collector thread.

use std::collections::HashSet;
use std::path::Path;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING};

/// The FileDescription of an executable's version resource, in its first language; `None` when it has none.
pub fn file_description(path: &Path) -> Option<String> {
    version_string(path, "FileDescription")
}

/// The CompanyName of an executable's version resource: the publisher column of the Startup apps page.
pub fn company_name(path: &Path) -> Option<String> {
    version_string(path, "CompanyName")
}

fn version_string(path: &Path, field: &str) -> Option<String> {
    let name = HSTRING::from(path.as_os_str());
    let size = unsafe { GetFileVersionInfoSizeW(&name, None) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    unsafe { GetFileVersionInfoW(&name, None, size, data.as_mut_ptr().cast()) }.ok()?;
    // `unit`: VerQueryValue gives a value's length in bytes, a string's in characters (2 bytes each)
    let query = |sub: &str, unit: usize| -> Option<&[u8]> {
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), &HSTRING::from(sub), &mut ptr, &mut len) };
        if !ok.as_bool() || ptr.is_null() || len == 0 {
            return None;
        }
        // the pointer is into `data`; check it before reading
        let start = ptr as usize;
        let base = data.as_ptr() as usize;
        (start >= base && start < base + data.len()).then(|| unsafe {
            std::slice::from_raw_parts(ptr.cast::<u8>(), (base + data.len() - start).min(len as usize * unit))
        })
    };
    // the languages the resource has; the usual US English pairs as a fallback
    let mut langs: Vec<String> = query(r"\VarFileInfo\Translation", 1)
        .map(|b| {
            b.as_chunks::<4>()
                .0
                .iter()
                .map(|c| format!("{:04x}{:04x}", u16::from_le_bytes([c[0], c[1]]), u16::from_le_bytes([c[2], c[3]])))
                .collect()
        })
        .unwrap_or_default();
    langs.extend(["040904b0".into(), "040904e4".into(), "04090000".into()]);
    langs.iter().find_map(|lang| {
        let bytes = query(&format!(r"\StringFileInfo\{lang}\{field}"), 2)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        let text = String::from_utf16_lossy(&units).trim().to_string();
        (!text.is_empty()).then_some(text)
    })
}

/// Processes with a window the user can switch to: visible, not owned by another window, not a tool window, not
/// hidden by the system (cloaked, as suspended Store apps are) and with a title. The same test Alt+Tab uses.
pub fn window_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let pids = unsafe { &mut *(lparam.0 as *mut HashSet<u32>) };
        if switchable(hwnd) {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != 0 {
                pids.insert(pid);
            }
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut pids as *mut _ as isize));
    }
    pids
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowState {
    Visible,
    Minimized,
    Hidden,
}

/// A minimized window still needs its charts (121). A visible window wins if both are present.
/// These queries send no message to the window, so a hung window cannot hold up the collector.
pub fn own_window() -> WindowState {
    struct Search {
        pid: u32,
        state: WindowState,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == search.pid && unsafe { IsWindowVisible(hwnd).as_bool() } {
            if !unsafe { IsIconic(hwnd).as_bool() } {
                search.state = WindowState::Visible;
                return false.into();
            }
            search.state = WindowState::Minimized;
        }
        true.into()
    }
    let mut search = Search { pid: std::process::id(), state: WindowState::Hidden };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut search as *mut _ as isize));
    }
    search.state
}

fn switchable(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return false;
        }
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let mut cloaked = 0u32;
        let read = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        );
        !(read.is_ok() && cloaked != 0)
    }
}

/// A part of Windows: its program is in the Windows folder, or it is a process whose program can't be read at all
/// unelevated (the kernel's, services'), which Task Manager lists under Windows processes too.
pub fn is_windows_component(exe: Option<&Path>, windir: &Path) -> bool {
    match exe {
        None => true,
        Some(p) => {
            let p = p.to_string_lossy().to_lowercase();
            let w = windir.to_string_lossy().to_lowercase();
            p.starts_with(&format!("{}\\", w.trim_end_matches('\\')))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notepad_and_explorer_have_their_own_names() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let explorer = Path::new(&windir).join("explorer.exe");
        let d = file_description(&explorer).expect("explorer has a description");
        assert!(!d.is_empty() && !d.ends_with(".exe"), "{d}");
        assert_eq!(file_description(Path::new(r"C:\does\not\exist.exe")), None);
    }

    #[test]
    fn windows_folder_programs_are_windows_components() {
        let w = Path::new(r"C:\Windows");
        assert!(is_windows_component(Some(Path::new(r"C:\WINDOWS\System32\svchost.exe")), w));
        assert!(is_windows_component(None, w));
        assert!(!is_windows_component(Some(Path::new(r"C:\Program Files\App\app.exe")), w));
        assert!(!is_windows_component(Some(Path::new(r"C:\WindowsApps\x.exe")), w));
    }

    #[test]
    fn window_enumeration_runs() {
        // a test runs without a window of its own; only that the call works and returns plain PIDs
        let pids = window_pids();
        assert!(!pids.contains(&0));
    }
}

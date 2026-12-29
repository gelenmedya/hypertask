//! What Windows starts at sign-in, read from this machine: the real registry, Startup folders, shortcuts, processes,
//! disk and environment behind rf-startup's traits (rustyfiles has its own, in rf-win, with the parts that start
//! programs; HyperTask only reads, and switches an entry on or off the way Task Manager does). Every call here may
//! block (a shortcut on a dead network share, a hung shell), so the page runs `list` and `set_enabled` on a thread of
//! their own.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rf_startup::collect::{
    FolderFile, Machine, ProcessSnapshot, RegistryRead, RunningImages, ShortcutData, Shortcuts, StartupFolders, collect,
};
use rf_startup::command::{Environment, Files};
use rf_startup::model::{Hive, RegData, RegValue, Source, SourceKind, StartupEntry, View};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLongPathNameW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_BINARY, REG_CREATE_KEY_DISPOSITION, REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW,
};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemTimeAsFileTime, GetWindowsDirectoryW};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Startup, IShellLinkDataList, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    ShellLink, SLGP_RAWPATH,
};
use windows::core::{GUID, Interface, PCWSTR, PWSTR};

/// A registry value longer than this is read as a value of an unknown kind (nothing that starts at sign-in is this big).
const MAX_VALUE_BYTES: u32 = 4 * 1024 * 1024;
/// How long a probe of a path on another machine may take: an offline server must not hold the list once per entry.
const NETWORK_PROBE_LIMIT: Duration = Duration::from_secs(3);
/// `SLDF_RUNAS_USER`: the shortcut asks to run as administrator.
const SLDF_RUNAS_USER: u32 = 0x2000;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Every entry Windows would start at sign-in for this user. Read-only. May block.
pub fn list() -> Vec<StartupEntry> {
    collect(&Machine {
        registry: &SystemRegistry,
        folders: &SystemFolders,
        shortcuts: &SystemShortcuts,
        processes: &SystemProcesses,
        files: &SystemFiles,
        env: &SystemEnv,
    })
}

// ---------------------------------------------------------------------------------------------------- the registry

fn root_of(hive: Hive) -> HKEY {
    match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    }
}

struct SystemRegistry;

impl RegistryRead for SystemRegistry {
    fn values(&self, hive: Hive, view: View, key: &str) -> Option<Vec<RegValue>> {
        let sub = wide(key);
        let flag = match view {
            View::Native => KEY_WOW64_64KEY,
            View::Wow32 => KEY_WOW64_32KEY,
        };
        let mut h = HKEY::default();
        // SAFETY: `sub` is NUL-terminated and outlives the call; the key is closed below; only the query right is asked.
        unsafe {
            if RegOpenKeyExW(root_of(hive), PCWSTR(sub.as_ptr()), None, KEY_QUERY_VALUE | flag, &mut h) != ERROR_SUCCESS {
                return None;
            }
            let out = enum_values(h);
            let _ = RegCloseKey(h);
            Some(out)
        }
    }
}

fn decode_value(ty: u32, bytes: &[u8]) -> RegData {
    let text = |b: &[u8]| {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        from_wide(&units)
    };
    if ty == REG_SZ.0 {
        RegData::Sz(text(bytes))
    } else if ty == REG_EXPAND_SZ.0 {
        RegData::ExpandSz(text(bytes))
    } else if ty == REG_BINARY.0 {
        RegData::Binary(bytes.to_vec())
    } else if ty == REG_DWORD.0 && bytes.len() == 4 {
        RegData::Dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    } else {
        RegData::Other(ty)
    }
}

/// SAFETY: `h` is an open key with the query-value right.
unsafe fn enum_values(h: HKEY) -> Vec<RegValue> {
    let (mut count, mut max_name, mut max_data) = (0u32, 0u32, 0u32);
    // SAFETY: the out-pointers are valid for the call.
    let info = unsafe {
        RegQueryInfoKeyW(h, None, None, None, None, None, None, Some(&mut count), Some(&mut max_name), Some(&mut max_data), None, None)
    };
    if info != ERROR_SUCCESS {
        return Vec::new();
    }
    let max_data = max_data.min(MAX_VALUE_BYTES);
    let mut name_buf = vec![0u16; max_name as usize + 2];
    let mut data_buf = vec![0u8; max_data as usize + 2];
    let mut out = Vec::new();
    for i in 0..count {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut ty = 0u32;
        // SAFETY: the buffers are as long as the lengths say.
        let r = unsafe {
            RegEnumValueW(
                h,
                i,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut ty),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if r == ERROR_NO_MORE_ITEMS {
            break;
        }
        if r == ERROR_MORE_DATA {
            // grew since the size was asked for: not a start-up command, and not worth a second try
            if let Some(name) = name_buf.get(..name_len as usize) {
                out.push(RegValue { name: String::from_utf16_lossy(name), data: RegData::Other(ty) });
            }
            continue;
        }
        if r != ERROR_SUCCESS {
            continue;
        }
        let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
        if name.is_empty() {
            // the key's (Default) value: not a named entry
            continue;
        }
        out.push(RegValue { name, data: decode_value(ty, &data_buf[..(data_len as usize).min(data_buf.len())]) });
    }
    out
}

// ------------------------------------------------------------------------------- Startup folders and shortcuts

fn known_folder(id: GUID) -> Option<PathBuf> {
    // SAFETY: the returned string is copied and freed at once.
    unsafe {
        let p = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

struct SystemFolders;

impl StartupFolders for SystemFolders {
    fn files(&self, source: Source) -> Option<Vec<FolderFile>> {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        let id = match source {
            Source::StartupFolderUser => FOLDERID_Startup,
            Source::StartupFolderCommon => FOLDERID_CommonStartup,
            _ => return None,
        };
        let dir = known_folder(id)?;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                continue;
            }
            out.push(FolderFile {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: entry.path().to_string_lossy().into_owned(),
                hidden: meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0,
            });
        }
        Some(out)
    }
}

struct SystemShortcuts;

impl Shortcuts for SystemShortcuts {
    fn read(&self, path: &str) -> Option<ShortcutData> {
        // SAFETY: COM calls on this thread, which joined an apartment first; every buffer is as long as it is said to be.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let file: IPersistFile = link.cast().ok()?;
            let w = wide(path);
            file.Load(PCWSTR(w.as_ptr()), STGM_READ).ok()?;
            let mut buf = vec![0u16; 32768];
            let mut fd = Default::default();
            let _ = link.GetPath(&mut buf, &mut fd, SLGP_RAWPATH.0 as u32);
            let target = from_wide(&buf);
            buf.fill(0);
            let _ = link.GetArguments(&mut buf);
            let args = from_wide(&buf);
            buf.fill(0);
            let _ = link.GetWorkingDirectory(&mut buf);
            let working_dir = from_wide(&buf);
            let show = link.GetShowCmd().map(|s| s.0).unwrap_or(1);
            let run_as_admin = link.cast::<IShellLinkDataList>().and_then(|dl| dl.GetFlags()).is_ok_and(|f| f & SLDF_RUNAS_USER != 0);
            Some(ShortcutData { target, args, working_dir, show, run_as_admin })
        }
    }
}

// ----------------------------------------------------------------------- processes, disk, environment

struct SystemProcesses;

impl RunningImages for SystemProcesses {
    fn images(&self) -> Vec<String> {
        self.snapshot().images
    }

    /// The image paths of every process that can be asked; the file names of those that cannot (an elevated or protected
    /// process is not opened by this token) are kept apart, so a program that runs elevated is not called "not running".
    fn snapshot(&self) -> ProcessSnapshot {
        let mut out = ProcessSnapshot::default();
        let mut buf = Vec::new();
        let Ok(all) = crate::win::sysproc::processes(&mut buf) else { return out };
        for p in all.into_iter().filter(|p| p.pid != 0) {
            match crate::win::sysproc::image_path(p.pid) {
                Some(path) => out.images.push(path.to_string_lossy().into_owned()),
                None => out.unreadable_names.push(p.name),
            }
        }
        out
    }
}

/// A path on another machine: a UNC path (not the `\\?\` form of a local one), or a drive letter that maps to one.
fn is_network_path(path: &str, drive_is_remote: impl Fn(char) -> bool) -> bool {
    let p = path.trim_start();
    if let Some(rest) = p.strip_prefix(r"\\?\") {
        return rest.get(..4).is_some_and(|u| u.eq_ignore_ascii_case(r"UNC\"));
    }
    if p.starts_with(r"\\") || p.starts_with("//") {
        return true;
    }
    let b = p.as_bytes();
    b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() && drive_is_remote(b[0] as char)
}

fn drive_is_remote(letter: char) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    let root = wide(&format!("{letter}:\\"));
    // SAFETY: `root` is NUL-terminated; this asks for the drive's type without touching the network.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_REMOTE }
}

#[derive(Default)]
struct SystemFiles;

impl SystemFiles {
    fn probe(&self, path: &str, want: impl Fn(&std::fs::Metadata) -> bool + Send + 'static) -> bool {
        if path.contains('\0') {
            return false;
        }
        if !is_network_path(path, drive_is_remote) {
            return std::fs::metadata(path).is_ok_and(|m| want(&m));
        }
        // a path on another machine is asked on a thread of its own, with a limit; one that runs out counts as absent
        let p = path.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(std::fs::metadata(&p).is_ok_and(|m| want(&m)));
        });
        rx.recv_timeout(NETWORK_PROBE_LIMIT).unwrap_or(false)
    }
}

impl Files for SystemFiles {
    fn is_file(&self, path: &str) -> bool {
        self.probe(path, |m| m.is_file())
    }
    fn exists(&self, path: &str) -> bool {
        self.probe(path, |_| true)
    }
    fn long_path(&self, path: &str) -> String {
        if is_network_path(path, drive_is_remote) {
            return path.to_string();
        }
        let w = wide(path);
        let mut buf = vec![0u16; 1024];
        // SAFETY: `w` is NUL-terminated; the buffer is as long as it is said to be.
        let n = unsafe { GetLongPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
        if n == 0 || n > buf.len() {
            return path.to_string();
        }
        String::from_utf16_lossy(&buf[..n])
    }
}

struct SystemEnv;

impl Environment for SystemEnv {
    fn expand(&self, s: &str) -> String {
        rf_startup::command::expand_with(s, &|name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()))
    }

    /// The system folder, the Windows folder, then `PATH`.
    fn search_dirs(&self) -> Vec<String> {
        let mut dirs = Vec::new();
        let mut buf = vec![0u16; 1024];
        // SAFETY: the buffer is as long as it is said to be.
        unsafe {
            let n = GetSystemDirectoryW(Some(&mut buf)) as usize;
            if n > 0 && n <= buf.len() {
                dirs.push(String::from_utf16_lossy(&buf[..n]));
            }
            let n = GetWindowsDirectoryW(Some(&mut buf)) as usize;
            if n > 0 && n <= buf.len() {
                dirs.push(String::from_utf16_lossy(&buf[..n]));
            }
        }
        if let Some(path) = std::env::var_os("PATH") {
            for d in std::env::split_paths(&path) {
                let d = d.to_string_lossy().trim().trim_matches('"').to_string();
                if !d.is_empty() {
                    dirs.push(self.expand(&d));
                }
            }
        }
        dirs
    }
}

// ------------------------------------------------------------------------------------------ switching on and off

/// Whether the entry's source has a `StartupApproved` key, which is what Task Manager's switch writes. The policy keys and
/// RunOnce have none.
pub fn can_switch(entry: &StartupEntry) -> bool {
    entry.source.approval_subkey().is_some()
}

/// Switches an entry on or off the way Task Manager does: one binary value named after the entry under the
/// `StartupApproved` key of the entry's own hive. The entry itself is untouched, so the change is undone by writing the
/// other value. A machine-wide entry's switch is in `HKLM`, as on this machine Windows keeps every such record there and
/// none in `HKCU` (checked 2026-12-18): a per-user record for it might be ignored by Explorer, leaving an entry shown as
/// off that still starts. So it needs administrator rights, and without them the change is refused and says so.
pub fn set_enabled(entry: &StartupEntry, enabled: bool) -> Result<(), String> {
    let Some((hive, key)) = entry.source.approval_key() else {
        return Err(crate::text::startup_no_switch().into());
    };
    if entry.source.kind() == SourceKind::RunOnce {
        return Err(crate::text::startup_no_switch().into());
    }
    let now = {
        // SAFETY: a plain query.
        let ft = unsafe { GetSystemTimeAsFileTime() };
        (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
    };
    let bytes = rf_startup::approved::encode(enabled, now);
    write_binary(root_of(hive), &key, &entry.name, &bytes)
}

fn write_binary(root: HKEY, key: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
    let sub = wide(key);
    let value = wide(name);
    let mut h = HKEY::default();
    let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
    // SAFETY: the strings are NUL-terminated and outlive the calls; the key is closed below.
    unsafe {
        let r = RegCreateKeyExW(
            root,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut h,
            Some(&mut disposition),
        );
        if r == ERROR_ACCESS_DENIED {
            return Err(crate::text::startup_requires_admin().into());
        }
        if r != ERROR_SUCCESS {
            return Err(windows::core::Error::from(r.to_hresult()).message());
        }
        let r = RegSetValueExW(h, PCWSTR(value.as_ptr()), None, REG_BINARY, Some(bytes));
        let _ = RegCloseKey(h);
        if r != ERROR_SUCCESS {
            return Err(windows::core::Error::from(r.to_hresult()).message());
        }
    }
    Ok(())
}

/// The program's publisher, from its version resource; empty when it has none or the file is not there.
pub fn publisher(program: &str) -> String {
    if program.is_empty() {
        return String::new();
    }
    crate::win::appinfo::company_name(Path::new(program)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_read_without_administrator_rights() {
        let entries = list();
        // every entry is named, and the order is the sources' order
        assert!(entries.iter().all(|e| !e.name.is_empty()));
        assert!(entries.windows(2).all(|p| p[0].source <= p[1].source));
    }

    #[test]
    fn a_network_path_is_told_from_a_local_one() {
        assert!(is_network_path(r"\\server\share\x.exe", |_| false));
        assert!(!is_network_path(r"\\?\C:\x.exe", |_| false));
        assert!(is_network_path(r"Z:\x.exe", |c| c == 'Z'));
        assert!(!is_network_path(r"C:\x.exe", |c| c == 'Z'));
    }
}

//! Replacing Windows' Task Manager with HyperTask (gelenmedya/hypertask#1, and the Ctrl+Shift+Esc part of
//! gelenmedya/rustyfiles#1156, where it was agreed the switch lives in the add-on, not in rustyfiles).
//!
//! The way is the Image File Execution Options `Debugger` value on `taskmgr.exe`: whenever Windows starts an
//! executable of that name (Ctrl+Shift+Esc, Ctrl+Alt+Del's Task Manager, `taskmgr` from Run, the taskbar menu),
//! it starts the `Debugger` program instead. That is how Process Explorer's "Replace Task Manager" does it.
//!
//! Three consequences shaped this module:
//!
//! - The value lives under HKLM, so writing it needs administrator rights. HyperTask itself never writes it
//!   unelevated: `replace` and `restore` are called from the elevated helper (`--replace-task-manager` /
//!   `--restore-task-manager`, see `crate::elevate`), reached through the UAC prompt the user already knows from
//!   "Run as administrator". If HyperTask is not elevated, `replace`/`restore` fail rather than pretend.
//! - Only a value that names this program — its current exe, or any path whose file name is
//!   `hypertask.exe`, so an update that moved the add-on to a new versioned folder still counts — is ever
//!   removed. A `Debugger` someone else set (Process Explorer, a debugger the user attached) is left alone,
//!   and enabling reports it instead of overwriting it quietly. A value whose target file no longer exists
//!   is treated the same way, so a `Debugger` left pointing at a deleted copy can be restored away instead
//!   of leaving Task Manager broken system-wide.
//! - There is no renamed-copy way to start the real Task Manager past the value: a renamed copy of
//!   `taskmgr.exe` exits at once on recent Windows (measured on this machine: a copy named anything else
//!   exits with code 58 and shows no window). The sidebar's "Open Windows Task Manager" row therefore
//!   starts the real one by full path with `DEBUG_ONLY_THIS_PROCESS` and an immediate detach, which never
//!   consults the value (`win::shell`, from #14), and reports a failure as a toast. For an administrator
//!   account running HyperTask unelevated, that debugged start is itself refused (`ERROR_ELEVATION_REQUIRED`),
//!   and the row falls back to the elevated helper's `--open-task-manager` job, which makes the same start
//!   from an elevated token behind the UAC prompt.

use std::path::Path;

use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_CREATE_KEY_DISPOSITION, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::HSTRING;

/// The Image File Execution Options key for `taskmgr.exe`, relative to HKLM.
const IFEO_TASKMGR: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";

/// The value Windows consults when an executable named `taskmgr.exe` is started.
const DEBUGGER: &str = "Debugger";

/// What the replacement is, in one place: the `Debugger` value is either absent, ours, or someone else's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Replacement {
    /// No `Debugger` value: Windows' Task Manager is the one that opens.
    Windows,
    /// The value points at this program: HyperTask opens in its place.
    Ours { path: String },
    /// The value points at another program (Process Explorer, a debugger): left untouched.
    Other { value: String },
}

/// The current state, read without administrator rights (the key is world-readable). Callers read this on a
/// background thread and keep the result; it is never read per frame.
pub fn replacement() -> Replacement {
    match debugger_value() {
        None => Replacement::Windows,
        Some(value) if is_ours(&value, &self_exe_string()) => Replacement::Ours { path: value },
        Some(value) => Replacement::Other { value },
    }
}

/// Turns the replacement on: `taskmgr.exe` starts HyperTask from now on.
///
/// Fails when another program owns the value (it is not overwritten), when this program's path cannot be
/// quoted, or when the write is refused — which, unelevated, it always is; the caller runs this elevated.
pub fn replace() -> Result<(), String> {
    let state = replacement();
    if let Replacement::Other { value } = &state {
        return Err(format!("the Task Manager replacement already points at {value}"));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = replacement_target(&exe, std::env::var_os("LOCALAPPDATA").as_deref().map(Path::new));
    let data = debugger_data(&exe).ok_or_else(|| "HyperTask's path cannot be used as the replacement".to_string())?;
    if !needs_write(&state, &data) {
        return Ok(());
    }
    set_debugger(&data).map_err(|e| format!("writing the Task Manager replacement failed (error {})", e.0))
}

// Use the same verified installation as the shortcut. Older and portable installs have no junction (88).
fn replacement_target(exe: &Path, local: Option<&Path>) -> std::path::PathBuf {
    local.and_then(|base| super::shortcut::stable_target(exe, base)).unwrap_or_else(|| exe.to_owned())
}

/// Whether `replace` has to write the value to make the switch true: there is no value, or the value is ours
/// but does not name this exe exactly — a copy in an older versioned folder, a moved one, or a target file
/// that is gone. Writing our path in that last case is what keeps `taskmgr` opening HyperTask: without it the
/// dialog says the replacement is on while `taskmgr` starts a file that is not there.
fn needs_write(state: &Replacement, exe: &str) -> bool {
    match state {
        Replacement::Windows => true,
        Replacement::Ours { path } => !same_program(path, exe),
        Replacement::Other { .. } => false,
    }
}

/// Turns the replacement off, but only when it is this program's: another program's value stays.
pub fn restore() -> Result<(), String> {
    match replacement() {
        Replacement::Windows => Ok(()),
        Replacement::Ours { .. } => delete_debugger().map_err(|e| format!("removing the Task Manager replacement failed (error {})", e.0)),
        Replacement::Other { value } => Err(format!("the Task Manager replacement points at {value}, not at HyperTask")),
    }
}

/// The `Debugger` value's text, or `None` when there is none (or it cannot be read).
fn debugger_value() -> Option<String> {
    let key = open_key(KEY_READ).ok()?;
    let value = query_string(key, DEBUGGER);
    unsafe {
        let _ = RegCloseKey(key);
    }
    value.filter(|v| !v.trim().is_empty())
}

fn self_exe_string() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The `Debugger` data for `exe`: its quoted path, as Process Explorer writes it, so a path with spaces works.
fn debugger_data(exe: &Path) -> Option<String> {
    let s = exe.to_str()?;
    if s.contains('"') {
        return None;
    }
    Some(format!("\"{s}\""))
}

/// Whether a `Debugger` value names `exe`: quoted or not, any case, slashes either way, and nothing but the
/// path (a value with arguments after the path is not ours).
fn same_program(value: &str, exe: &str) -> bool {
    fn norm(s: &str) -> String {
        s.trim().trim_matches('"').replace('/', "\\").to_lowercase()
    }
    !exe.is_empty() && norm(value) == norm(exe)
}

/// Whether a `Debugger` value is this program's, in any of the three ways an update or a move can leave it:
///
/// 1. it names the current exe exactly (the common case);
/// 2. its target's file name is `hypertask.exe` — an update to a new versioned folder, or a move, leaves the
///    value pointing at the old copy, and restoring must still be allowed or Task Manager stays broken
///    system-wide;
/// 3. its target no longer exists — a `Debugger` left pointing at a deleted file breaks every `taskmgr`
///    start, so it counts as ours for restore (and only its file name, never a live other program's path,
///    can make it ours any other way).
///
/// `replace()` still refuses on `Other`, and `Other` is only ever a value naming a file that exists and is
/// not this program — so process explorer's or a debugger's live value is never overwritten or removed.
fn is_ours(value: &str, exe: &str) -> bool {
    if same_program(value, exe) {
        return true;
    }
    let path = target_path(value);
    if path.is_empty() {
        return false;
    }
    if file_name_is(&path, "hypertask.exe") {
        return true;
    }
    !Path::new(&path).exists()
}

/// The `Debugger` value's target path, as Windows resolves it before starting the value: the quoted part when
/// it starts with a quote (arguments after it are not quoted), otherwise through the first `.exe` followed by
/// a space, a tab or the end of the value, with `%VAR%` expanded and `/` read as `\`. Only this
/// path is ever probed for existence, so a live other program's value must not survive here as a literal
/// `%ProgramFiles%\...` or as `exe` plus arguments — either would read as missing and then as ours, and
/// Restore would delete the other program's value.
fn target_path(value: &str) -> String {
    let v = value.trim();
    let raw = match v.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest).trim(),
        None => {
            // A folder like Tools.exe.backup can also contain ".exe". Cutting there would make a live target look deleted.
            let end = v.to_ascii_lowercase().match_indices(".exe")
                .map(|(i, ext)| i + ext.len())
                .find(|&end| v[end..].starts_with([' ', '\t']))
                .unwrap_or(v.len());
            &v[..end]
        }
    };
    expand_env(raw).replace('/', "\\")
}

/// `ExpandEnvironmentStringsW` on `s`, or `s` unchanged when the call fails: a path without variables comes
/// back the same, and a value that cannot be expanded is still probed as written.
fn expand_env(s: &str) -> String {
    let src: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(windows::core::PCWSTR(src.as_ptr()), Some(&mut buf)) };
    if n == 0 || n as usize > buf.len() {
        return s.to_string();
    }
    // The returned count includes the terminating null.
    String::from_utf16_lossy(&buf[..n as usize - 1])
}

/// Whether `path`'s file name (the part after the last `\`) equals `name`, ignoring case.
fn file_name_is(path: &str, name: &str) -> bool {
    path.rsplit('\\').next().is_some_and(|f| f.eq_ignore_ascii_case(name))
}

fn open_key(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Result<HKEY, WIN32_ERROR> {
    let mut key = HKEY::default();
    let subkey = HSTRING::from(IFEO_TASKMGR);
    let r = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, &subkey, None, access | KEY_WOW64_64KEY, &mut key) };
    if r.0 == 0 {
        Ok(key)
    } else {
        Err(r)
    }
}

fn create_key() -> Result<HKEY, WIN32_ERROR> {
    let mut key = HKEY::default();
    let mut disposition = REG_CREATE_KEY_DISPOSITION(0);
    let subkey = HSTRING::from(IFEO_TASKMGR);
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &subkey,
            None,
            windows::core::PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            None,
            &mut key,
            Some(&mut disposition),
        )
    };
    if r.0 == 0 {
        Ok(key)
    } else {
        Err(r)
    }
}

fn set_debugger(data: &str) -> Result<(), WIN32_ERROR> {
    let key = create_key()?;
    let name = HSTRING::from(DEBUGGER);
    let bytes: Vec<u16> = data.encode_utf16().chain(Some(0)).collect();
    let r = unsafe {
        RegSetValueExW(
            key,
            &name,
            None,
            REG_SZ,
            Some(std::slice::from_raw_parts(bytes.as_ptr().cast(), bytes.len() * 2)),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if r.0 == 0 {
        Ok(())
    } else {
        Err(r)
    }
}

fn delete_debugger() -> Result<(), WIN32_ERROR> {
    // KEY_QUERY_VALUE is what `key_is_empty`'s RegQueryInfoKeyW needs below.
    let key = open_key(KEY_SET_VALUE | windows::Win32::System::Registry::KEY_QUERY_VALUE)?;
    let name = HSTRING::from(DEBUGGER);
    let r = unsafe { RegDeleteValueW(key, &name) };
    // When that value was the only thing in the key, remove the key too: a machine that never had the
    // replacement has no `taskmgr.exe` key under Image File Execution Options, so restoring puts the
    // registry back exactly as it was instead of leaving an empty key behind. An empty key is harmless to
    // Windows, but it would still be there after a restore. Only an empty key is touched, so nothing that
    // belongs to another program can be lost.
    let empty = r.0 == 0 && key_is_empty(key);
    unsafe {
        let _ = RegCloseKey(key);
    }
    if empty {
        let subkey = HSTRING::from(IFEO_TASKMGR);
        // Best effort: a key someone else filled again, or a refused delete, leaves the key as it is and
        // the value is already gone, which is what restore promised.
        let _ = unsafe { RegDeleteKeyExW(HKEY_LOCAL_MACHINE, &subkey, KEY_WOW64_64KEY.0, None) };
    }
    // Deleting a value that has just been removed by someone else is success.
    if r.0 == 0 || r.0 == 2 {
        Ok(())
    } else {
        Err(r)
    }
}

/// Whether `key` holds no values and no subkeys: the only state in which deleting the whole key touches
/// nothing but the value that was just removed.
fn key_is_empty(key: HKEY) -> bool {
    let mut subkeys = 0u32;
    let mut values = 0u32;
    let r = unsafe {
        RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    r.0 == 0 && subkeys == 0 && values == 0
}

/// A `REG_SZ` or `REG_EXPAND_SZ` value's text, read with the two-call size pattern; `None` on any failure or
/// a non-string value. An expandable string counts as a value like any other string: another tool's
/// `Debugger` of that type is reported as `Other`, never read as absent and overwritten.
fn query_string(key: HKEY, name: &str) -> Option<String> {
    let name = HSTRING::from(name);
    let mut kind = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    let r = unsafe { RegQueryValueExW(key, &name, None, Some(&mut kind), None, Some(&mut len)) };
    if r.0 != 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) || len < 2 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let r = unsafe {
        RegQueryValueExW(
            key,
            &name,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    };
    if r.0 != 0 {
        return None;
    }
    buf.truncate(len as usize);
    let units: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    let text: String = String::from_utf16_lossy(&units);
    Some(text.trim_end_matches('\0').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_target_survives_a_version_change() {
        use std::fs;
        let local = std::env::temp_dir().join(format!("hypertask replacement {}", std::process::id()));
        fs::create_dir(&local).unwrap();
        let addon = local.join(r"rustyfiles-addons\hypertask");
        let first = addon.join(r"0.3.1\hypertask.exe");
        let next = addon.join(r"0.3.2\hypertask.exe");
        for exe in [&first, &next] {
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(exe, b"test").unwrap();
        }
        let current = addon.join("current");
        let link = |version| {
            assert!(std::process::Command::new("cmd").current_dir(&addon)
                .args(["/d", "/c", "mklink", "/J", "current", version]).output().unwrap().status.success());
        };
        assert_eq!(replacement_target(&first, Some(&local)), first);
        link("0.3.1");
        let chosen = replacement_target(&first, Some(&local));
        let saved = Replacement::Ours { path: debugger_data(&chosen).unwrap() };
        assert!(!needs_write(&saved, &debugger_data(&chosen).unwrap()));
        assert_eq!(replacement_target(&next, Some(&local)), next);
        assert_eq!(replacement_target(&first, None), first);
        fs::remove_dir(&current).unwrap();
        link("0.3.2");
        fs::remove_file(&first).unwrap();
        let follows_update = chosen.canonicalize().ok() == Some(next.canonicalize().unwrap());
        fs::remove_dir(&current).unwrap();
        fs::remove_dir_all(&local).unwrap();
        assert!(follows_update, "the selected path must still open the installed version");
    }

    #[test]
    fn the_debugger_data_is_the_quoted_path() {
        assert_eq!(debugger_data(Path::new(r"C:\tools\hypertask.exe")).as_deref(), Some("\"C:\\tools\\hypertask.exe\""));
        assert_eq!(debugger_data(Path::new(r"C:\Program Files\HyperTask\hypertask.exe")).as_deref(), Some("\"C:\\Program Files\\HyperTask\\hypertask.exe\""));
        assert_eq!(debugger_data(Path::new("C:\\bad\"name.exe")), None);
    }

    #[test]
    fn a_live_value_with_variables_or_arguments_is_not_ours() {
        let exe = r"C:\data\addons\hypertask\0.1.2\hypertask.exe";
        let system32 = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());

        // A `REG_EXPAND_SZ` value of another live program: probed unexpanded, the literal `%SystemRoot%\...`
        // never exists, so it would read as a missing target, count as ours, and Restore would delete it.
        let expandable = r"%SystemRoot%\System32\notepad.exe";
        assert!(Path::new(&expand_env(expandable)).exists());
        assert!(Path::new(&target_path(expandable)).exists());
        assert!(!is_ours(expandable, exe));

        // An unquoted value carrying arguments: the arguments are not part of the path, so probing the whole
        // string would find nothing, count it as ours, and Restore would delete another program's value.
        let with_args = format!(r"{system32}\System32\notepad.exe /e");
        assert!(Path::new(&target_path(&with_args)).exists());
        assert!(!is_ours(&with_args, exe));
        assert_eq!(target_path(&with_args), format!(r"{system32}\System32\notepad.exe"));

        // The same two shapes over a target that really is gone stay ours, so Task Manager can be repaired.
        assert!(is_ours(r"%SystemRoot%\no-such-folder-9f3b\gone-tool.exe", exe));
        assert!(is_ours(r"C:\no-such-folder-9f3b\gone-tool.exe /e", exe));

        // A quoted path keeps its arguments ignored, expanded or not.
        assert!(Path::new(&target_path(r#""%SystemRoot%\System32\notepad.exe" /e"#)).exists());
        assert!(!is_ours(r#""%SystemRoot%\System32\notepad.exe" /e"#, exe));
    }

    #[test]
    fn an_exe_inside_a_folder_name_does_not_hide_a_live_replacement() {
        let dir = std::env::temp_dir().join(format!("hypertask-path-{}.Exe.backup", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let tool = dir.join("viewer.EXE");
        std::fs::File::create_new(&tool).unwrap();
        let value = format!("{}\t/e another.exe", tool.display());
        let ours = is_ours(&value, r"C:\apps\hypertask.exe");
        std::fs::remove_file(&tool).unwrap();
        std::fs::remove_dir(&dir).unwrap();

        assert!(!ours, "a live replacement must be left alone");
        assert_eq!(target_path(&value), tool.to_str().unwrap());
        assert_eq!(target_path(r"C:\Tools\app.exe.old.EXE"), r"C:\Tools\app.exe.old.EXE");
    }

    #[test]
    fn replace_writes_when_the_value_is_missing_or_points_elsewhere() {
        let exe = r"C:\data\addons\hypertask\0.1.2\hypertask.exe";
        // Nothing set, and ours but stale: both need this exe's path written, so `taskmgr` really starts it.
        assert!(needs_write(&Replacement::Windows, exe));
        assert!(needs_write(&Replacement::Ours { path: r#""C:\data\addons\hypertask\0.1.1\hypertask.exe""#.into() }, exe));
        assert!(needs_write(&Replacement::Ours { path: r#""C:\no-such-folder-9f3b\gone-tool.exe""#.into() }, exe));
        // Already this exe: nothing to write, and unelevated it must not try. Another program's: refused
        // before this point, and never written here either.
        assert!(!needs_write(&Replacement::Ours { path: format!("\"{exe}\"") }, exe));
        assert!(!needs_write(&Replacement::Other { value: r#""C:\tools\procexp64.exe""#.into() }, exe));
    }

    #[test]
    fn only_our_own_path_counts_as_ours() {
        let exe = r"C:\data\addons\hypertask\0.1.1\hypertask.exe";
        assert!(same_program("\"C:\\data\\addons\\hypertask\\0.1.1\\hypertask.exe\"", exe));
        assert!(same_program(exe, exe));
        assert!(same_program("c:/DATA/Addons/HyperTask/0.1.1/HYPERTASK.EXE", exe));
        assert!(!same_program(r"C:\tools\procexp64.exe", exe));
        assert!(!same_program("\"C:\\data\\addons\\hypertask\\0.1.1\\hypertask.exe\" --url", exe));
        assert!(!same_program(exe, ""));
    }

    #[test]
    fn a_stale_or_deleted_value_still_counts_as_ours() {
        let exe = r"C:\data\addons\hypertask\0.1.2\hypertask.exe";
        // An update to a new versioned folder leaves the value pointing at the old copy: by file name it is
        // still this program, so restoring it stays allowed instead of leaving Task Manager broken.
        assert!(is_ours(r#""C:\data\addons\hypertask\0.1.1\hypertask.exe""#, exe));
        assert!(is_ours(r"C:\data\addons\hypertask\0.1.1\hypertask.exe --flag", exe));
        assert!(is_ours(r"C:\moved\HYPERTASK.EXE", exe));
        assert!(!file_name_is(r"C:\tools\procexp64.exe", "hypertask.exe"));
        assert!(file_name_is(r"C:\moved\hypertask.exe", "hypertask.exe"));
        // The current exe itself, and a value naming a file that does not exist anywhere.
        assert!(is_ours(exe, exe));
        assert!(is_ours(r#""C:\no-such-folder-9f3b\gone-tool.exe""#, exe));
        // A living other program's exe is never ours: never overwritten by `replace`, never removed by
        // `restore`, whatever its path looks like.
        let system32 = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let live_other = format!(r"{system32}\System32\notepad.exe");
        assert!(Path::new(&live_other).exists());
        assert!(!is_ours(&live_other, exe));
        assert!(!is_ours("", exe));
        assert!(!is_ours(r#""""#, exe));
    }

    /// The same steps `delete_debugger` takes (delete the value, then drop the key when nothing is left),
    /// on a throwaway key under HKCU so no administrator rights are needed: the key is gone afterwards, as
    /// restoring on a machine that had no `taskmgr.exe` key leaves the registry.
    #[test]
    fn a_key_left_with_nothing_in_it_is_deleted() {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, RegSetValueExW};
        let path = r"Software\hypertask-test-restore-key";
        let subkey = HSTRING::from(path);
        let open = |access| {
            let mut key = HKEY::default();
            let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, None, access, &mut key) };
            (r, key)
        };
        let create = || {
            let mut key = HKEY::default();
            let mut disposition = REG_CREATE_KEY_DISPOSITION(0);
            let r = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    &subkey,
                    None,
                    windows::core::PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_QUERY_VALUE,
                    None,
                    &mut key,
                    Some(&mut disposition),
                )
            };
            assert_eq!(r.0, 0, "creating the throwaway key failed");
            key
        };
        let delete_key = || unsafe { RegDeleteKeyExW(HKEY_CURRENT_USER, &subkey, 0, None) };

        // A leftover from an interrupted earlier run must not make this one pass by accident.
        let _ = delete_key();
        let key = create();
        let name = HSTRING::from(DEBUGGER);
        let data: Vec<u16> = r"hypertask.exe".encode_utf16().chain(Some(0)).collect();
        let r = unsafe {
            RegSetValueExW(
                key,
                &name,
                None,
                REG_SZ,
                Some(std::slice::from_raw_parts(data.as_ptr().cast(), data.len() * 2)),
            )
        };
        assert_eq!(r.0, 0);
        assert!(!key_is_empty(key), "a key holding the Debugger value must not be deleted");
        let r = unsafe { RegDeleteValueW(key, &name) };
        assert_eq!(r.0, 0);
        assert!(key_is_empty(key));
        unsafe {
            let _ = RegCloseKey(key);
        }
        let r = delete_key();
        assert_eq!(r.0, 0, "an empty key is deleted, as restore puts the registry back");
        let (r, _) = open(KEY_QUERY_VALUE);
        assert_ne!(r.0, 0, "the key is gone, not left behind empty");
    }
}

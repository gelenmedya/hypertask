//! Explorer and elevation.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gpui_kit::http_client::Url;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Diagnostics::Debug::DebugActiveProcessStop;
use windows::Win32::System::Threading::{
    CreateProcessW, DEBUG_ONLY_THIS_PROCESS, GetCurrentProcess, OpenProcessToken, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, PWSTR, w};

/// Both managers accept Explorer's selection syntax. Going straight to rustyfiles avoids a window
/// of Explorer that is only there for "Catch Explorer windows" to close (85).
pub fn reveal(path: &Path) -> std::io::Result<()> {
    let class = if path.parent().is_some_and(|p| p.parent().is_none()) { "Drive" } else { "Directory" };
    let manager = selection_manager(class, super::registry::class_string);
    reveal_with(path, manager.as_deref(), select_from_desktop, |args| {
        std::process::Command::new("explorer.exe").raw_arg(args).spawn().map(|_| ())
    })
}

/// Only the default folder command written by rustyfiles or its Store launcher supports this handoff.
/// Never run a registry command line, or take over a more specific file manager's verb.
fn selection_manager(class: &str, read: impl Fn(&str, &str) -> Option<String>) -> Option<String> {
    let command = read(r"Folder\shell\open\command", "")?;
    let exe = command.strip_prefix('"')?.strip_suffix(r#"" "%1""#)?;
    let name = Path::new(exe).file_name()?;
    if !(name.eq_ignore_ascii_case("rustyfiles.exe") || name.eq_ignore_ascii_case("rustyfiles-open.exe"))
        || !matches!(exe.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..])
        || exe[3..].contains(['"', '\0', ':', '/', '%'])
        || exe[3..].split('\\').any(|s| s.is_empty() || s.ends_with(['.', ' ']))
    {
        return None;
    }
    for kind in ["Folder", class] {
        let verb = read(&format!(r"{kind}\shell"), "").unwrap_or_default();
        if !verb.is_empty() && !verb.eq_ignore_ascii_case("none") && !verb.eq_ignore_ascii_case("open") {
            return None;
        }
        let key = format!(r"{kind}\shell\open\command");
        if read(&key, "DelegateExecute").is_some_and(|v| !v.is_empty())
            || (kind == class && read(&key, "").is_some_and(|v| !v.eq_ignore_ascii_case(&command)))
        {
            return None;
        }
    }
    Some(exe.to_owned())
}

/// Ask the running desktop to open the selection in its own context, even if HyperTask was elevated.
/// If the desktop is unavailable, never start a user-configured executable from HyperTask itself.
fn select_from_desktop(exe: &str, args: &str) -> bool {
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IDispatch, IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::core::{BSTR, Interface};

    let path = Path::new(exe);
    if !super::icons::is_local_fixed(path) || !path.is_file() {
        return false;
    }
    // SAFETY: the variants and strings live through each call. Release the COM interfaces on this
    // worker before uninitializing its apartment, including when a query fails.
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_err() {
            return false;
        }
        let result = (|| -> windows::core::Result<()> {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let empty = VARIANT::default();
            let desktop = windows.FindWindowSW(&VARIANT::from(CSIDL_DESKTOP as i32), &empty, SWC_DESKTOP, &mut 0, SWFO_NEEDDISPATCH)?;
            let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
            let background: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
            let shell: IShellDispatch2 = background.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
            shell.ShellExecute(&BSTR::from(exe), &VARIANT::from(args), &empty, &VARIANT::from("open"), &VARIANT::from(SW_SHOWNORMAL.0))
        })();
        CoUninitialize();
        result.is_ok()
    }
}

fn reveal_with(
    path: &Path,
    manager: Option<&str>,
    dispatch: impl FnOnce(&str, &str) -> bool,
    explorer: impl FnOnce(&str) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let file = path.to_string_lossy();
    if file.contains(['"', '\0']) || file.ends_with(['\\', '/']) || path.file_name().is_none() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let args = format!("/select,\"{file}\"");
    if manager.is_some_and(|exe| dispatch(exe, &args)) {
        return Ok(());
    }
    explorer(&args)
}

/// The search term may change the path, query or fragment, never the site or the program Windows opens (69).
pub fn search_url(template: &str, query: &str) -> Option<Url> {
    let (before, after) = template.split_once("{query}")?;
    let (scheme, rest) = before.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    // Check the literal address before the URL parser can repair a missing host or treat a backslash as a slash.
    let authority = &rest[..rest.find(['/', '?', '#'])?];
    if authority.is_empty() || authority.contains('@') || authority.ends_with(':') {
        return None;
    }
    for part in [before, after] {
        if part.contains(['{', '}', '\\', '"', '<', '>', '|']) || part.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        for escape in part.split('%').skip(1) {
            if !escape.as_bytes().get(..2)?.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
        }
    }
    // Only a query parameter reads a plus as a space. A literal plus in the name is already %2B.
    let mut term = encode_query(query);
    if !before.contains('?') || before.contains('#') {
        term = term.replace('+', "%20");
    }
    let url = Url::parse(&format!("{before}{term}{after}")).ok()?;
    (url.has_host() && url.username().is_empty() && url.password().is_none()).then_some(url)
}

/// Opens a search address in the default browser.
pub fn search_online(url: &Url) {
    let wide: Vec<u16> = url.as_str().encode_utf16().chain(Some(0)).collect();
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

/// Percent-encoding for a query string: letters, digits and `-._~` stay, a space is `+`, everything else is
/// its UTF-8 bytes in `%XX`.
fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The file's Properties sheet, as Explorer shows it. The sheet runs on a thread of the shell's own; this thread
/// only asks for it, with COM set up as the shell needs.
pub fn properties(path: &Path) {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{SHOP_FILEPATH, SHObjectProperties};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let _ = SHObjectProperties(None, SHOP_FILEPATH, PCWSTR(wide.as_ptr()), PCWSTR::null());
        if com {
            CoUninitialize();
        }
    }
}

/// The Services console (services.msc), as Task Manager's "Open Services".
pub fn open_services_console() {
    unsafe {
        ShellExecuteW(None, w!("open"), w!("services.msc"), None, None, SW_SHOWNORMAL);
    }
}

/// The Windows Task Manager (`%SystemRoot%\System32\taskmgr.exe`), started the way that bypasses the IFEO
/// `Debugger` value entirely: `CreateProcess` with `DEBUG_ONLY_THIS_PROCESS`, then an immediate detach, so
/// Windows starts the real program from its full path and never consults the value (from #14; it supersedes
/// the renamed-copy idea, which does not start on recent Windows — see `win::replace`). Whether the
/// replacement is on or not, this opens the real one; the sidebar's row reports a failure as a toast.
///
/// For an administrator account running HyperTask unelevated, `taskmgr.exe` is an auto-elevating program and
/// this medium-integrity `CreateProcess` is refused with `ERROR_ELEVATION_REQUIRED` (measured on Windows 10
/// by the maintainer). The only other way in, `ShellExecute`, goes through the elevation service and reads
/// the IFEO value, so it would start HyperTask again. That one failure therefore goes through the elevated
/// helper (`--open-task-manager`), which makes the same debugged start from an elevated token behind the
/// usual UAC prompt. A standard (non-administrator) account never sees it: `taskmgr.exe` runs unelevated
/// for it, so the direct start above succeeds.
pub fn open_windows_task_manager() -> Result<(), OpenError> {
    match start_task_manager() {
        Ok(()) => Ok(()),
        Err(Launch::ElevationRequired) => open_windows_task_manager_elevated(),
        Err(Launch::Failed(e)) => Err(OpenError::Failed(e)),
    }
}

/// Why the real Task Manager did not open: the UAC prompt was declined (nothing was being changed or
/// tried and left unfinished, so it gets its own wording), or the start failed some other way.
pub enum OpenError {
    Declined,
    Failed(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Declined => f.write_str("the elevation prompt was declined"),
            OpenError::Failed(why) => f.write_str(why),
        }
    }
}

/// Maps the elevated helper's outcome to `OpenError`: a declined prompt is `Declined` (its own "was not
/// opened" line), a helper that ran and failed is the failed start. Split out so the mapping is testable
/// without a UAC prompt.
fn open_error(outcome: crate::elevate::Outcome) -> Result<(), OpenError> {
    match outcome {
        crate::elevate::Outcome::Done => Ok(()),
        crate::elevate::Outcome::Declined => Err(OpenError::Declined),
        crate::elevate::Outcome::Refused => Err(OpenError::Failed(crate::text::taskmgr_open_failed().to_string())),
    }
}

/// How starting the real Task Manager directly from this process can end: it started, the token was too
/// low for an auto-elevating `taskmgr.exe` (the helper's case), or it failed some other way (the toast's
/// text). Split out so the fallback decision is the only thing tied to the elevation error.
enum Launch {
    ElevationRequired,
    Failed(String),
}

fn start_task_manager() -> Result<(), Launch> {
    let exe = system_taskmgr_path();
    let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut cmd_w: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain(Some(0)).collect();
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    // SAFETY: `exe_w` and `cmd_w` are NUL-terminated UTF-16 buffers outliving `CreateProcessW`.
    let created = unsafe {
        CreateProcessW(
            PCWSTR(exe_w.as_ptr()),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            DEBUG_ONLY_THIS_PROCESS,
            None,
            None,
            &si,
            &mut pi,
        )
    };
    if let Err(e) = created {
        use windows::Win32::Foundation::ERROR_ELEVATION_REQUIRED;
        if e.code() == ERROR_ELEVATION_REQUIRED.to_hresult() {
            return Err(Launch::ElevationRequired);
        }
        return Err(Launch::Failed(e.to_string()));
    }

    // SAFETY: `pi.dwProcessId`, `pi.hThread`, and `pi.hProcess` were initialized by `CreateProcessW`.
    unsafe {
        let detach = DebugActiveProcessStop(pi.dwProcessId);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        detach.map_err(|e| Launch::Failed(e.to_string()))
    }
}

/// The elevation fallback: the elevated helper (`--open-task-manager`) makes the debugged start from an
/// administrator token, behind the UAC prompt the user already knows from the replacement toggle. A
/// declined prompt is not a failed change: nothing was altered and Task Manager was simply not opened,
/// so it is reported as `Declined` for its own line rather than the toggle's cancellation wording; a
/// helper that ran but could not start Task Manager says so.
fn open_windows_task_manager_elevated() -> Result<(), OpenError> {
    open_error(crate::elevate::run_open_task_manager(Some(&crate::i18n::active_tag()), None))
}

fn system_taskmgr_path() -> PathBuf {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is valid for `buf.len()` UTF-16 code units.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len])).join("taskmgr.exe");
    }
    PathBuf::from(r"C:\Windows\System32\taskmgr.exe")
}

/// Whether HyperTask runs with an elevated (administrator) token.
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

static RESTART_ARGS: OnceLock<Vec<String>> = OnceLock::new();

/// What the elevated instance is started with: this one's language and theme, and `--after` with this PID so it
/// waits for this window to close instead of handing the start back to it (see `single`).
pub fn set_restart_args(args: Vec<String>) {
    let _ = RESTART_ARGS.set(args);
}

/// One command line from arguments that hold no '\"' (language codes, theme names, numbers). The quoting
/// itself lives in `win::elevate::quote_args`, shared with the replacement's helper.
fn command_line(args: &[String]) -> String {
    crate::win::elevate::quote_args(args)
}

/// Starts a new HyperTask with the UAC prompt. Returns false when the user declined the prompt
/// or the start failed; the caller keeps running in that case.
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let wide: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let params = command_line(RESTART_ARGS.get().map_or(&[][..], Vec::as_slice));
    let params: Vec<u16> = params.encode_utf16().chain(Some(0)).collect();
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(wide.as_ptr()),
            PCWSTR(params.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    r.0 as isize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registered_manager_selects_the_file_without_starting_explorer() {
        let exe = r"C:\Program Files\rustyfiles\rustyfiles.exe";
        let file = Path::new(r"C:\Some files\é, one.exe");
        let mut sent = false;
        reveal_with(file, Some(exe), |program, args| {
            assert_eq!(program, exe);
            assert_eq!(args, r#"/select,"C:\Some files\é, one.exe""#);
            sent = true;
            true
        }, |_| panic!("Explorer started despite the default manager")).unwrap();
        assert!(sent);
    }

    #[test]
    fn only_the_registered_folder_handler_can_take_the_selection() {
        let manager = |folder: &str, verb: &str, directory: Option<&str>| {
            selection_manager("Directory", |key, value| match (key, value) {
                (r"Folder\shell\open\command", "") => Some(folder.into()),
                (r"Directory\shell", "") => Some(verb.into()),
                (r"Directory\shell\open\command", "") => directory.map(str::to_owned),
                _ => None,
            })
        };
        let command = r#""C:\File Manager\RustyFiles.exe" "%1""#;
        assert_eq!(manager(command, "open", Some(command)).as_deref(), Some(r"C:\File Manager\RustyFiles.exe"));
        assert!(manager(r#""D:\store\rustyfiles-open.exe" "%1""#, "none", None).is_some());
        assert!(manager(command, "other", None).is_none());
        assert!(selection_manager("Drive", |key, value| match (key, value) {
            (r"Folder\shell\open\command", "") => Some(command.into()),
            (r"Drive\shell\open\command", "DelegateExecute") => Some("another handler".into()),
            _ => None,
        }).is_none());
        assert!(manager(command, "open", Some(r#""C:\other.exe" "%1""#)).is_none());
        assert!(selection_manager("Directory", |_, _| None).is_none());
        for bad in [
            r#""C:\rustyfiles\other.exe" "%1""#,
            r#""C:\rustyfiles.exe" --switch "%1""#,
            r#""rustyfiles.exe" "%1""#,
            r#""\\server\share\rustyfiles.exe" "%1""#,
            r#""\\?\C:\rustyfiles.exe" "%1""#,
            r#""C:\other\..\rustyfiles.exe" "%1""#,
            r#""C:\other.exe" "C:\rustyfiles.exe" "%1""#,
        ] {
            assert!(manager(bad, "", None).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_missing_manager_or_failed_handoff_falls_back_once_with_the_same_selection() {
        let file = Path::new(r"C:\a b\c.exe");
        for manager in [None, Some(r"C:\Apps\rustyfiles.exe")] {
            let mut attempted = false;
            let result = reveal_with(file, manager, |_, _| {
                attempted = true;
                false
            }, |args| {
                assert_eq!(args, r#"/select,"C:\a b\c.exe""#);
                Err(std::io::ErrorKind::NotFound.into())
            });
            assert_eq!(attempted, manager.is_some());
            assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        }
        let invalid = Path::new(r#"C:\bad"name.exe"#);
        let result = reveal_with(invalid, Some("unused"), |_, _| panic!(), |_| panic!());
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_query_is_percent_encoded() {
        assert_eq!(encode_query("chrome.exe Google Chrome"), "chrome.exe+Google+Chrome");
        assert_eq!(encode_query("a&b=ц"), "a%26b%3D%D1%86");
    }

    #[test]
    fn search_encodes_only_the_term_and_keeps_the_sites_parameters() {
        let url = search_url("https://example.org/find?in=a%2Fb&q={query}&lang=en", "C++ &ц=#?%").unwrap();
        assert_eq!(url.as_str(), "https://example.org/find?in=a%2Fb&q=C%2B%2B+%26%D1%86%3D%23%3F%25&lang=en");
        let url = search_url("HTTP://localhost:8080/find/{query}?lang=en", "a b/c+").unwrap();
        assert_eq!(url.as_str(), "http://localhost:8080/find/a%20b%2Fc%2B?lang=en");
        let url = search_url("https://[::1]/?lang=en#find={query}", "a b+c").unwrap();
        assert_eq!(url.as_str(), "https://[::1]/?lang=en#find=a%20b%2Bc");
    }

    #[test]
    fn search_requires_one_placeholder_after_a_fixed_web_host() {
        for template in [
            "https://example.org/search",
            "https://example.org/?q={query}&other={query}",
            "https://example.org/?q={query}&other={unknown}",
            "file:///search/{query}",
            "javascript:search({query})",
            "https:example.org/?q={query}",
            "https:///{query}",
            "https://{query}.example.org/",
            "https://example.org:{query}/",
            "https://user:pass@example.org/{query}",
            "https://example.org:70000/{query}",
            "https://example.org\\search/{query}",
            "https://example.org/\0?q={query}",
            "https://example.org/\n?q={query}",
            "https://example.org/a b/{query}",
            "https://example.org/%2{query}",
        ] {
            assert!(search_url(template, "test").is_none(), "{template:?}");
        }
    }

    #[test]
    fn each_argument_is_quoted() {
        let args = ["--lang".to_string(), "ru-RU".to_string()];
        assert_eq!(command_line(&args), "\"--lang\" \"ru-RU\"");
        assert_eq!(command_line(&[]), "");
    }

    /// A declined prompt for "Open Windows Task Manager" is `Declined`, not the toggle's failure, and a
    /// helper that ran but failed says the start failed.
    #[test]
    fn a_declined_open_is_not_a_failed_change() {
        use crate::elevate::Outcome;
        assert!(matches!(open_error(Outcome::Done), Ok(())));
        assert!(matches!(open_error(Outcome::Declined), Err(OpenError::Declined)));
        match open_error(Outcome::Refused) {
            Err(OpenError::Failed(why)) => assert_eq!(why, crate::text::taskmgr_open_failed()),
            _ => panic!("a refused helper must report the failed start"),
        }
    }

    /// The direct debugged start, exercised for real: whichever way it ends, it must not error the way an
    /// unhandled start would (a missing `taskmgr.exe`, a refused detach). `ElevationRequired` — the
    /// auto-elevation refusal an administrator account gets unelevated — is a legitimate end, and the one
    /// the elevated helper exists for; `open_windows_task_manager` handles it. This test only reaches the
    /// helper path through that function, never by starting it from here under a UAC prompt.
    #[test]
    #[ignore = "live: starts the real Task Manager (or proves the elevation refusal)"]
    fn the_real_task_manager_starts_or_refuses_elevation() {
        match start_task_manager() {
            Ok(()) => {}
            Err(Launch::ElevationRequired) => {}
            Err(Launch::Failed(why)) => panic!("starting the real Task Manager failed for another reason: {why}"),
        }
    }
}

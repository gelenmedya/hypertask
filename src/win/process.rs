//! Ending processes safely: the PID is checked against the process's creation time first, so a
//! PID that was reused after the snapshot never gets terminated by mistake.

use std::fmt;

use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, HANDLE, HLOCAL, LocalFree, UNICODE_STRING,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetCurrentProcessId, GetProcessTimes, IsProcessCritical, OpenProcess,
    OpenProcessToken, GetProcessInformation, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_ACCESS_RIGHTS,
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, PROCESS_CREATION_FLAGS,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_TERMINATE, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    TerminateProcess,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use super::sysproc::filetime_ticks;
use crate::snapshot::ProcKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillError {
    /// The process already exited (nothing to do).
    Gone,
    /// The PID now belongs to another process: the original exited and its PID was reused.
    Reused,
    /// Windows refused: the process belongs to another user or to the system.
    AccessDenied,
    /// Ending it would crash Windows (csrss, wininit and the like), or it is HyperTask itself.
    Protected,
    Other(String),
}

impl fmt::Display for KillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KillError::Gone => f.write_str(crate::text::kill_gone()),
            KillError::Reused => f.write_str(crate::text::kill_reused()),
            KillError::AccessDenied => f.write_str(crate::text::kill_access_denied()),
            KillError::Protected => f.write_str(crate::text::kill_protected()),
            KillError::Other(e) => f.write_str(e),
        }
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32) -> Result<Handle, KillError> {
    open_with(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
}

fn open_with(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Result<Handle, KillError> {
    unsafe { OpenProcess(access, false, pid) }
    .map(Handle)
    .map_err(|e| {
        if e.code() == ERROR_INVALID_PARAMETER.to_hresult() {
            KillError::Gone
        } else if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
            KillError::AccessDenied
        } else {
            KillError::Other(e.message())
        }
    })
}

pub fn terminate(target: ProcKey) -> Result<(), KillError> {
    // PID 0 (Idle) and 4 (System) cannot be ended; HyperTask does not end itself from the list.
    if target.pid == 0 || target.pid == 4 || target.pid == unsafe { GetCurrentProcessId() } {
        return Err(KillError::Protected);
    }
    let h = open(target.pid)?;
    // the snapshot carries the same FILETIME, so the match is exact
    check_identity(&h, target)?;
    unsafe {
        TerminateProcess(h.0, 1).map_err(|e| {
            if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
                KillError::AccessDenied
            } else {
                KillError::Other(e.message())
            }
        })
    }
}

/// The PID still belongs to the process the snapshot saw, and it is not one Windows must keep at full speed.
fn check_identity(h: &Handle, target: ProcKey) -> Result<(), KillError> {
    unsafe {
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        // a failed read cannot show that the PID is still the same process, so it counts as reused
        if GetProcessTimes(h.0, &mut created, &mut exited, &mut kernel, &mut user).is_err()
            || filetime_ticks(created) != target.start_time
        {
            return Err(KillError::Reused);
        }
        let mut critical = BOOL(0);
        if IsProcessCritical(h.0, &mut critical).is_ok() && critical.as_bool() {
            return Err(KillError::Protected);
        }
    }
    Ok(())
}

/// Efficiency mode, as Windows 11's Task Manager sets it: EcoQoS (the process asks for the slowest, most frugal
/// cores and clocks) and the idle priority class. Off gives back normal priority and lets Windows decide again.
pub fn set_efficiency(target: ProcKey, on: bool) -> Result<(), KillError> {
    if target.pid <= 4 {
        return Err(KillError::Protected);
    }
    let h = open_with(target.pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)?;
    check_identity(&h, target)?;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: 1, // PROCESS_POWER_THROTTLING_CURRENT_VERSION
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    let denied = |e: windows::core::Error| {
        if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
            KillError::AccessDenied
        } else {
            KillError::Other(e.message())
        }
    };
    unsafe {
        SetProcessInformation(
            h.0,
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .map_err(denied)?;
        SetPriorityClass(h.0, if on { IDLE_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS }).map_err(denied)
    }
}

pub fn set_efficiency_all(targets: &[ProcKey], on: bool) -> KillReport {
    let mut report = KillReport::default();
    for t in targets {
        match set_efficiency(*t, on) {
            Ok(()) => report.ended += 1,
            Err(KillError::Gone | KillError::Reused) => report.already_gone += 1,
            Err(e) => report.failed.push((*t, e)),
        }
    }
    report
}

/// The priority classes the user can pick, as Task Manager's "Set priority" lists them. Real-time is left out on
/// purpose: a program at real-time priority can starve the mouse, the keyboard and this window, and a task manager
/// that offers it is one click from a frozen machine; Windows gives High to a program that asks without the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
}

impl Priority {
    /// In the order the menu lists them, lowest first.
    pub const ALL: [Priority; 5] =
        [Priority::Idle, Priority::BelowNormal, Priority::Normal, Priority::AboveNormal, Priority::High];

    fn class(self) -> PROCESS_CREATION_FLAGS {
        match self {
            Priority::Idle => IDLE_PRIORITY_CLASS,
            Priority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Priority::Normal => NORMAL_PRIORITY_CLASS,
            Priority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Priority::High => HIGH_PRIORITY_CLASS,
        }
    }

    /// The class a process's base priority (what `SystemProcessInformation` reports) stands for: 4 is idle, 6 below
    /// normal, 8 normal, 10 above normal and 13 high. Real-time (24) and anything else is `None`.
    pub fn from_base(base: i32) -> Option<Priority> {
        match base {
            4 => Some(Priority::Idle),
            6 => Some(Priority::BelowNormal),
            8 => Some(Priority::Normal),
            10 => Some(Priority::AboveNormal),
            13 => Some(Priority::High),
            _ => None,
        }
    }
}

/// Sets a process's priority class. The same checks as ending it: the PID still belongs to the process the snapshot
/// saw, and Windows' own critical processes are left alone.
pub fn set_priority(target: ProcKey, priority: Priority) -> Result<(), KillError> {
    if target.pid <= 4 {
        return Err(KillError::Protected);
    }
    let h = open_with(target.pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)?;
    check_identity(&h, target)?;
    unsafe { SetPriorityClass(h.0, priority.class()) }.map_err(|e| {
        if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
            KillError::AccessDenied
        } else {
            KillError::Other(e.message())
        }
    })
}

/// `ended` counts the processes changed.
pub fn set_priority_all(targets: &[ProcKey], priority: Priority) -> KillReport {
    let mut report = KillReport::default();
    for t in targets {
        match set_priority(*t, priority) {
            Ok(()) => report.ended += 1,
            Err(KillError::Gone | KillError::Reused) => report.already_gone += 1,
            Err(e) => report.failed.push((*t, e)),
        }
    }
    report
}

/// Whether a process is in efficiency mode: EcoQoS asked for. `None` where Windows can't say: reading the state
/// is refused on Windows 10 (E_INVALIDARG), though setting it works. Only worth asking about processes at idle
/// base priority (the collector reads that for every process anyway), so this opens a handful of processes a second.
pub fn in_efficiency_mode(pid: u32) -> Option<bool> {
    // reading the state needs the full query right, not the limited one
    let h = open_with(pid, PROCESS_QUERY_INFORMATION).ok()?;
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: 1,
        ..Default::default()
    };
    unsafe {
        GetProcessInformation(
            h.0,
            ProcessPowerThrottling,
            (&mut state as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .ok()?;
    Some(
        state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0
            && state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0,
    )
}

/// The outcome of ending a set of processes, for one message to the user.
#[derive(Debug, Default)]
pub struct KillReport {
    pub ended: usize,
    pub already_gone: usize,
    pub failed: Vec<(ProcKey, KillError)>,
}

impl KillReport {
    pub fn needs_admin(&self) -> bool {
        self.failed
            .iter()
            .any(|(_, e)| *e == KillError::AccessDenied)
    }
}

pub fn terminate_all(targets: &[ProcKey]) -> KillReport {
    let mut report = KillReport::default();
    for t in targets {
        match terminate(*t) {
            Ok(()) => report.ended += 1,
            Err(KillError::Gone | KillError::Reused) => report.already_gone += 1,
            Err(e) => report.failed.push((*t, e)),
        }
    }
    report
}

/// Restart launches the copy in the Windows folder. Never offer it for another program with that name (39).
pub fn is_explorer_exe(path: Option<&std::path::Path>) -> bool {
    let Some(path) = path else { return false };
    path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"))
        && path.parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(windows_dir().as_os_str()))
}

/// Ends the given Explorer process(es) and starts a fresh `explorer.exe` from the Windows folder.
/// Runs on a blocking thread (`blocking::run`), never on the window's thread.
///
/// WHY THE TOKEN. HyperTask often runs as administrator. An `explorer.exe` started from an elevated process
/// becomes an elevated shell when no other Explorer runs, and every program started from the taskbar or the
/// desktop would then run as administrator too. So the first Explorer's own token is copied before it ends and
/// the new one is started with it (`CreateProcessWithTokenW`, which an administrator may call): the shell comes
/// back exactly as it was. Unelevated, HyperTask's own token is the user's anyway and a plain start is used.
/// The Windows folder comes from Windows (`GetWindowsDirectoryW`), not from the environment, which the user
/// can change and an elevated process must not trust.
pub fn restart_explorer(targets: &[ProcKey]) -> Result<(), String> {
    use std::os::windows::process::CommandExt as _;

    let token = if super::shell::is_elevated() { targets.iter().find_map(|k| shell_token(k.pid)) } else { None };
    let report = terminate_all(targets);
    if let Some((_, why)) = report.failed.first() {
        if let Some(t) = token {
            unsafe {
                let _ = CloseHandle(t);
            }
        }
        return Err(why.to_string());
    }
    let exe = windows_dir().join("explorer.exe");
    if let Some(t) = token {
        let started = start_with_token(t, &exe);
        unsafe {
            let _ = CloseHandle(t);
        }
        return started;
    }
    if super::shell::is_elevated() {
        // (no token could be copied: an elevated start would make an elevated shell, so none is made; Windows starts
        // the shell again by itself when it ends)
        return Ok(());
    }
    // detach from HyperTask's process group so Explorer outlives it independently
    std::process::Command::new(&exe)
        .creation_flags((DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP).0)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The collector reads the directory before publishing any rows so the menu needs no system call.
pub(crate) fn windows_dir() -> &'static std::path::Path {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(read_windows_dir)
}

fn read_windows_dir() -> std::path::PathBuf {
    use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is valid for `buf.len()` UTF-16 code units.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    std::path::PathBuf::from(r"C:\Windows")
}

/// A primary copy of process `pid`'s token (the running Explorer's: the user's own, unelevated).
fn shell_token(pid: u32) -> Option<HANDLE> {
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY as TQ, TokenPrimary,
    };
    use windows::Win32::System::Threading::{OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TQ, &mut token);
        let _ = CloseHandle(process);
        opened.ok()?;
        let mut primary = HANDLE::default();
        let dup = DuplicateTokenEx(token, windows::Win32::Security::TOKEN_ACCESS_MASK(0x02000000), None, SecurityImpersonation, TokenPrimary, &mut primary);
        let _ = CloseHandle(token);
        dup.ok()?;
        Some(primary)
    }
}

/// Starts `exe` with `token` (a copy of the shell's own).
fn start_with_token(token: HANDLE, exe: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, LOGON_WITH_PROFILE, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessWithTokenW(token, LOGON_WITH_PROFILE, PCWSTR(app.as_ptr()), None, CREATE_UNICODE_ENVIRONMENT, None, None, &si, &mut pi)
            .map_err(|e| e.to_string())?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

/// What the inspector shows about a process and the snapshot does not carry: Windows only hands these out one
/// process at a time, each through its own call, so they are read when the inspector asks and never for every row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    /// The whole command line, as the process was started. `None` where Windows does not give it (another user's
    /// process, or a protected one, unelevated).
    pub command_line: Option<String>,
    /// "DOMAIN\name" of the account the process runs as.
    pub owner: Option<String>,
}

/// The longest command line read: Windows allows 32 767 characters, which is 64 KiB, plus the header. A larger
/// answer is refused, so a process cannot make the reader allocate without bound.
const COMMAND_LINE_CAP: usize = 128 * 1024;

/// Reads a process's command line and owner. It can block on a slow or stuck process, so it is called only from a
/// thread of its own (`blocking::run`), never the interface's. The PID is checked against the creation time first, as
/// for ending, so a PID that was reused is never described as the old process.
pub fn read_details(target: ProcKey) -> Result<Details, KillError> {
    let h = open_with(target.pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    unsafe {
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        if GetProcessTimes(h.0, &mut created, &mut exited, &mut kernel, &mut user).is_err()
            || filetime_ticks(created) != target.start_time
        {
            return Err(KillError::Reused);
        }
    }
    Ok(Details { command_line: command_line(&h), owner: owner(&h) })
}

fn command_line(h: &Handle) -> Option<String> {
    // 8-byte units: the UNICODE_STRING at the front is read in place and wants its pointer's alignment
    let mut buf = vec![0u64; 1024];
    loop {
        let mut needed = 0u32;
        let status = unsafe {
            NtQueryInformationProcess(
                h.0,
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut needed,
            )
        };
        if status.is_ok() {
            // SAFETY: a `u64` slice viewed as the bytes it holds
            let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len() * 8) };
            return unicode_string_in(bytes);
        }
        // STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL and STATUS_INFO_LENGTH_MISMATCH: the answer says how much
        let too_small = matches!(status.0 as u32, 0x8000_0005 | 0xC000_0023 | 0xC000_0004);
        let want = needed as usize;
        if !too_small || want <= buf.len() * 8 || want > COMMAND_LINE_CAP {
            return None;
        }
        buf = vec![0u64; want.div_ceil(8)];
    }
}

/// The text of the UNICODE_STRING at the front of `buf`, whose characters follow it inside the same buffer. A
/// pointer that leaves the buffer, or a length that does not fit, gives `None`: the bytes come from the system, but
/// the reader does not trust them to be well formed.
fn unicode_string_in(buf: &[u8]) -> Option<String> {
    let head = size_of::<UNICODE_STRING>();
    if buf.len() < head {
        return None;
    }
    // SAFETY: `buf` holds at least a whole UNICODE_STRING, and the read does not need alignment
    let us: UNICODE_STRING = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
    let len = us.Length as usize;
    if len == 0 {
        return None;
    }
    let (base, at) = (buf.as_ptr() as usize, us.Buffer.0 as usize);
    let start = at.checked_sub(base)?;
    if !len.is_multiple_of(2) || start < head || start.checked_add(len)? > buf.len() {
        return None;
    }
    let units: Vec<u16> = buf[start..start + len].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    Some(String::from_utf16_lossy(&units))
}

/// The account the process's token belongs to, "DOMAIN\name"; the SID's own text when the account cannot be named.
fn owner(h: &Handle) -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(h.0, TOKEN_QUERY, &mut token).ok()?;
        let token = Handle(token);
        let mut needed = 0u32;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut needed);
        if needed == 0 || needed as usize > 4096 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut needed)
            .ok()?;
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
        let (mut name_len, mut domain_len) = (name.len() as u32, domain.len() as u32);
        let mut kind = SID_NAME_USE::default();
        if LookupAccountSidW(
            PCWSTR::null(),
            sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut kind,
        )
        .is_ok()
            && name_len > 0
        {
            let name = String::from_utf16_lossy(&name[..name_len as usize]);
            let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
            return Some(if domain.is_empty() { name } else { format!("{domain}\\{name}") });
        }
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let s = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_pids_and_self_are_protected() {
        for pid in [0, 4, std::process::id()] {
            assert_eq!(
                terminate(ProcKey { pid, start_time: 0 }),
                Err(KillError::Protected)
            );
        }
    }

    fn priority_roundtrip(pid: u32) -> Result<(), KillError> {
        use windows::Win32::System::Threading::GetPriorityClass;
        let h = open_with(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        unsafe { GetProcessTimes(h.0, &mut created, &mut exited, &mut kernel, &mut user) }.unwrap();
        let key = ProcKey {
            pid,
            start_time: filetime_ticks(created),
        };
        set_priority(key, Priority::BelowNormal)?;
        assert_eq!(unsafe { GetPriorityClass(h.0) }, BELOW_NORMAL_PRIORITY_CLASS.0);
        set_priority(key, Priority::Normal)?;
        assert_eq!(unsafe { GetPriorityClass(h.0) }, NORMAL_PRIORITY_CLASS.0);
        // a wrong start time is still PID reuse, never an applied change
        assert_eq!(
            set_priority(ProcKey { start_time: 1, ..key }, Priority::High),
            Err(KillError::Reused)
        );
        Ok(())
    }

    #[test]
    fn priority_is_applied_to_a_real_process() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let result = priority_roundtrip(child.id());
        child.kill().unwrap();
        let _ = child.wait();
        result.unwrap();
    }

    #[test]
    fn a_wrong_start_time_is_treated_as_pid_reuse() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let wrong = ProcKey {
            pid: child.id(),
            start_time: 1,
        };
        assert_eq!(terminate(wrong), Err(KillError::Reused));
        assert!(
            child.try_wait().unwrap().is_none(),
            "the process must still be running"
        );
        child.kill().unwrap();
        let _ = child.wait();
    }

    #[test]
    fn efficiency_mode_goes_on_and_off() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let start_time = crate::win::sysproc::processes(&mut Vec::new())
            .unwrap()
            .into_iter()
            .find(|p| p.pid == child.id())
            .unwrap()
            .create_time;
        let key = ProcKey { pid: child.id(), start_time };
        // Windows 10 sets the state but can't read it back (None): then only the setting is checked
        assert_eq!(set_efficiency(key, true), Ok(()));
        assert_ne!(in_efficiency_mode(child.id()), Some(false));
        assert_eq!(set_efficiency(key, false), Ok(()));
        assert_ne!(in_efficiency_mode(child.id()), Some(true));
        assert_eq!(set_efficiency(ProcKey { pid: child.id(), start_time: 1 }, true), Err(KillError::Reused));
        child.kill().unwrap();
        let _ = child.wait();
    }

    fn spawn_sleeper() -> (std::process::Child, ProcKey) {
        let child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let start_time = crate::win::sysproc::processes(&mut Vec::new())
            .unwrap()
            .into_iter()
            .find(|p| p.pid == child.id())
            .unwrap()
            .create_time;
        let key = ProcKey { pid: child.id(), start_time };
        (child, key)
    }

    fn class_of(pid: u32) -> u32 {
        let h = open_with(pid, PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        unsafe { windows::Win32::System::Threading::GetPriorityClass(h.0) }
    }

    #[test]
    fn every_priority_can_be_set_and_is_checked_first() {
        let (mut child, key) = spawn_sleeper();
        for p in Priority::ALL {
            assert_eq!(set_priority(key, p), Ok(()), "{p:?}");
            assert_eq!(class_of(key.pid), p.class().0, "{p:?}");
        }
        assert_eq!(set_priority(ProcKey { pid: key.pid, start_time: 1 }, Priority::Idle), Err(KillError::Reused));
        assert_eq!(class_of(key.pid), Priority::High.class().0, "a reused PID must be left as it was");
        assert_eq!(set_priority(ProcKey { pid: 4, start_time: 0 }, Priority::Idle), Err(KillError::Protected));
        child.kill().unwrap();
        let _ = child.wait();
    }

    #[test]
    fn base_priorities_map_to_the_classes_and_real_time_to_none() {
        for p in Priority::ALL {
            let base = match p {
                Priority::Idle => 4,
                Priority::BelowNormal => 6,
                Priority::Normal => 8,
                Priority::AboveNormal => 10,
                Priority::High => 13,
            };
            assert_eq!(Priority::from_base(base), Some(p));
        }
        assert_eq!(Priority::from_base(24), None);
        assert_eq!(Priority::from_base(0), None);
    }

    #[test]
    fn a_batch_ends_what_it_may_and_leaves_the_rest() {
        let (mut ours, ours_key) = spawn_sleeper();
        let (mut reused, reused_key) = spawn_sleeper();
        let targets = [
            ProcKey { pid: reused_key.pid, start_time: 1 },
            ProcKey { pid: 4, start_time: 0 },
            ProcKey { pid: std::process::id(), start_time: 0 },
            ours_key,
        ];
        let report = terminate_all(&targets);
        assert_eq!((report.ended, report.already_gone), (1, 1));
        let protected = report.failed.iter().filter(|(_, e)| *e == KillError::Protected).count();
        assert_eq!((report.failed.len(), protected), (2, 2));
        assert!(ours.wait().is_ok(), "the matching process ended");
        assert!(reused.try_wait().unwrap().is_none(), "a process whose PID check failed is still running");
        reused.kill().unwrap();
        let _ = reused.wait();
    }

    #[test]
    fn a_matching_process_is_ended() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        // the creation time as the collector reads it, so this also checks that it matches GetProcessTimes
        let start_time = crate::win::sysproc::processes(&mut Vec::new())
            .unwrap()
            .into_iter()
            .find(|p| p.pid == child.id())
            .unwrap()
            .create_time;
        assert_eq!(
            terminate(ProcKey {
                pid: child.id(),
                start_time
            }),
            Ok(())
        );
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(1));
    }

    /// A UNICODE_STRING followed by its characters, the way the system returns a command line.
    fn canned(text: &str) -> Vec<u8> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let head = size_of::<UNICODE_STRING>();
        let mut buf = vec![0u8; head + units.len() * 2];
        let at = buf.as_ptr() as usize + head;
        buf[0..2].copy_from_slice(&((units.len() * 2) as u16).to_le_bytes());
        buf[2..4].copy_from_slice(&((units.len() * 2) as u16).to_le_bytes());
        buf[8..16].copy_from_slice(&(at as u64).to_le_bytes());
        for (i, u) in units.iter().enumerate() {
            buf[head + i * 2..head + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        buf
    }

    #[test]
    fn a_command_line_is_read_from_the_returned_buffer() {
        assert_eq!(unicode_string_in(&canned(r#""C:\Program Files\App\app.exe" --flag "é""#)).as_deref(), Some(r#""C:\Program Files\App\app.exe" --flag "é""#));
    }

    #[test]
    fn a_pointer_that_leaves_the_buffer_gives_nothing() {
        let mut buf = canned("abc");
        // points before the characters, into the header itself
        let inside = (buf.as_ptr() as usize + 8) as u64;
        buf[8..16].copy_from_slice(&inside.to_le_bytes());
        assert_eq!(unicode_string_in(&buf), None);
        // points far outside
        buf[8..16].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(unicode_string_in(&buf), None);
        // a length that runs past the end
        let mut buf = canned("abc");
        buf[0..2].copy_from_slice(&200u16.to_le_bytes());
        assert_eq!(unicode_string_in(&buf), None);
        // an odd length, an empty string and a buffer too short to hold the header
        let mut buf = canned("abc");
        buf[0..2].copy_from_slice(&5u16.to_le_bytes());
        assert_eq!(unicode_string_in(&buf), None);
        assert_eq!(unicode_string_in(&canned("")), None);
        assert_eq!(unicode_string_in(&[0u8; 4]), None);
    }

    fn own_key() -> ProcKey {
        let pid = std::process::id();
        let start_time =
            crate::win::sysproc::processes(&mut Vec::new()).unwrap().into_iter().find(|p| p.pid == pid).unwrap().create_time;
        ProcKey { pid, start_time }
    }

    #[test]
    fn the_details_of_our_own_process_are_read() {
        let d = read_details(own_key()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        let line = d.command_line.expect("a process can read its own command line");
        assert!(line.to_lowercase().contains(&name), "{line}");
        let owner = d.owner.expect("and its own owner");
        assert!(!owner.is_empty());
        // the same account the environment names
        let user = std::env::var("USERNAME").unwrap_or_default();
        assert!(user.is_empty() || owner.to_lowercase().ends_with(&user.to_lowercase()), "{owner} / {user}");
    }

    #[test]
    fn details_of_a_reused_pid_are_refused() {
        let wrong = ProcKey { pid: std::process::id(), start_time: 1 };
        assert_eq!(read_details(wrong), Err(KillError::Reused));
    }

    #[test]
    fn the_details_of_a_child_show_its_arguments() {
        let mut child = std::process::Command::new("cmd").args(["/c", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
        let start_time = crate::win::sysproc::processes(&mut Vec::new())
            .unwrap()
            .into_iter()
            .find(|p| p.pid == child.id())
            .unwrap()
            .create_time;
        let d = read_details(ProcKey { pid: child.id(), start_time });
        child.kill().unwrap();
        let _ = child.wait();
        let line = d.unwrap().command_line.unwrap();
        assert!(line.contains("ping -n 30"), "{line}");
    }

    #[test]
    fn is_explorer_exe_matches_only_explorer_case_insensitively() {
        use std::path::Path;
        assert!(is_explorer_exe(Some(&windows_dir().join("explorer.exe"))));
        assert!(is_explorer_exe(Some(&windows_dir().join("EXPLORER.EXE"))));
        assert!(!is_explorer_exe(Some(&windows_dir().join(r"Tools\explorer.exe"))));
        assert!(!is_explorer_exe(Some(Path::new(r"C:\Tools\explorer.exe"))));
        assert!(!is_explorer_exe(Some(Path::new("explorer.exe"))));
        assert!(!is_explorer_exe(Some(Path::new(r"C:\Windows\notepad.exe"))));
        assert!(!is_explorer_exe(Some(Path::new(r"C:\Windows\explorer.exe.bak"))));
        assert!(!is_explorer_exe(None));
    }
}

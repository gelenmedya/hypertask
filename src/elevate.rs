//! The elevated helper: the short-lived process that does the jobs Windows needs administrator rights
//! for (see `win::replace`).
//!
//! HyperTask shows its window unelevated. Turning the Task Manager replacement on or off means writing
//! under HKLM, so the user is asked through the usual UAC prompt (`win::shell::relaunch_elevated`'s pattern,
//! generalized here): a new instance of the same exe starts elevated with `--replace-task-manager` (or
//! `--restore-task-manager`), does the one write, and exits with a code the window reads back:
//!
//! - `0`: done. `1`: the prompt was declined or the start failed. `2`: the registry refused (the value is
//!   another program's, or the write itself failed).
//!
//! The helper also starts the real Task Manager for an administrator account running HyperTask
//! unelevated (`--open-task-manager`): `taskmgr.exe` is an auto-elevating program there, so
//! `CreateProcess` from a medium-integrity process is refused with `ERROR_ELEVATION_REQUIRED`, and only an
//! elevated process can make the debugged start that bypasses the IFEO value. The helper does that start,
//! detaches from the child at once, and exits `0` (or `2` when the start itself failed); the child
//! keeps running, which is the point — it is not waited on.
//!
//! The helper inherits the sender's language and theme like the administrator restart does, so if it has to
//! report anything it speaks the user's language; it shows no window of its own.

pub(crate) const REPLACE_ARG: &str = "--replace-task-manager";
pub(crate) const RESTORE_ARG: &str = "--restore-task-manager";
pub(crate) const OPEN_TASKMGR_ARG: &str = "--open-task-manager";
pub(crate) const UNINSTALL_ARG: &str = "--uninstall";

/// The exit codes the helper reports back through its process handle.
pub(crate) const EXIT_OK: u32 = 0;
pub(crate) const EXIT_DECLINED: u32 = 1;
pub(crate) const EXIT_REFUSED: u32 = 2;

/// What a toggle asked for, from the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Replace,
    Restore,
}

/// What the helper is asked to do, from the command line: a registry toggle, or one debugged start of
/// the real Task Manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Toggle(Toggle),
    OpenTaskManager,
}

/// Runs the helper's one job and returns the process exit code. Called from `main` before the window exists,
/// and only when this instance is elevated (the elevated helper itself): an unelevated start with the flag is
/// refused, so the flag can never be used to write the value quietly. The same refusal covers
/// `OpenTaskManager`: without elevation its start would fail the same way the unelevated one did.
pub fn run(job: Job) -> u32 {
    if !crate::win::shell::is_elevated() {
        log::warn!("the elevated helper was started without administrator rights; refusing");
        return EXIT_REFUSED;
    }
    let result = match job {
        Job::Toggle(Toggle::Replace) => crate::win::replace::replace(),
        Job::Toggle(Toggle::Restore) => crate::win::replace::restore(),
        Job::OpenTaskManager => crate::win::shell::open_windows_task_manager().map_err(|e| e.to_string()),
    };
    match result {
        Ok(()) => EXIT_OK,
        Err(why) => {
            log::warn!("the elevated helper's job failed: {why}");
            EXIT_REFUSED
        }
    }
}

/// How a toggle ended, as the window needs to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The UAC prompt was declined, or the helper could not be started.
    Declined,
    /// The helper ran but the change was refused (another program owns the value, or the write failed).
    Refused,
}

impl Outcome {
    /// A successful helper exit alone cannot tell us what the taskbar will open (40).
    pub fn verified(self, toggle: Toggle, state: Option<&crate::win::replace::Status>) -> Self {
        use crate::win::replace::Status;
        match (self, toggle, state) {
            (Self::Done, Toggle::Replace, Some(Status::Active))
            | (Self::Done, Toggle::Restore, Some(Status::Windows)) => Self::Done,
            (Self::Done, _, _) => Self::Refused,
            _ => self,
        }
    }

    fn from_exit(code: u32) -> Outcome {
        match code {
            EXIT_OK => Outcome::Done,
            EXIT_DECLINED => Outcome::Declined,
            _ => Outcome::Refused,
        }
    }
}

/// What `--uninstall` does: turns the Task Manager replacement off when it is HyperTask's (another program's
/// value is left alone, and with none there is nothing to do). Writing under HKLM needs administrator rights,
/// so an unelevated start asks through the UAC prompt, as the switch in the window does. Always exits 0:
/// a declined prompt must not stop the removal, and the replacement is shown again the next time HyperTask
/// runs.
pub fn uninstall(lang: Option<&str>, theme: Option<&str>) -> u32 {
    if !matches!(crate::win::replace::replacement(), crate::win::replace::Replacement::Ours { .. }) {
        return EXIT_OK;
    }
    if crate::win::shell::is_elevated() {
        if let Err(e) = crate::win::replace::restore() {
            log::warn!("uninstall: {e}");
        }
    } else if run_toggle(Toggle::Restore, lang, theme) != Outcome::Done {
        log::warn!("uninstall: the Task Manager replacement was not turned off");
    }
    EXIT_OK
}

/// Starts the elevated helper for `toggle`, waits for it on a background thread, and reports how it ended.
/// Returns `Declined` at once when the start itself fails (including a declined prompt, which `ShellExecuteW`
/// reports as a handle at or below 32).
pub fn run_toggle(toggle: Toggle, lang: Option<&str>, theme: Option<&str>) -> Outcome {
    run_job(Job::Toggle(toggle), lang, theme)
}

/// Starts the elevated helper to open the real Task Manager (the `ERROR_ELEVATION_REQUIRED` fallback in
/// `win::shell`), waits for it on a background thread, and reports how it ended. The helper detaches from
/// the Task Manager it starts, so its exit only says whether that start happened.
pub fn run_open_task_manager(lang: Option<&str>, theme: Option<&str>) -> Outcome {
    run_job(Job::OpenTaskManager, lang, theme)
}

/// Starts the elevated helper for `job`, waits for it on a background thread, and reports how it ended.
/// Returns `Declined` at once when the start itself fails (including a declined prompt, which `ShellExecuteW`
/// reports as a handle at or below 32).
fn run_job(job: Job, lang: Option<&str>, theme: Option<&str>) -> Outcome {
    let Ok(exe) = std::env::current_exe() else {
        return Outcome::Declined;
    };
    let flag = match job {
        Job::Toggle(Toggle::Replace) => REPLACE_ARG,
        Job::Toggle(Toggle::Restore) => RESTORE_ARG,
        Job::OpenTaskManager => OPEN_TASKMGR_ARG,
    };
    let mut args: Vec<String> = vec![flag.to_string()];
    if let Some(lang) = lang.filter(|v| !v.is_empty() && !v.contains('"')) {
        args.extend(["--lang".to_string(), lang.to_string()]);
    }
    if let Some(theme) = theme.filter(|v| !v.is_empty() && !v.contains('"')) {
        args.extend(["--theme".to_string(), theme.to_string()]);
    }
    let params = crate::win::elevate::quote_args(&args);
    let Some(handle) = crate::win::elevate::spawn_elevated(&exe, &params) else {
        return Outcome::Declined;
    };
    Outcome::from_exit(crate::win::elevate::wait_exit_code(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unelevated_helper_is_refused() {
        // The test runner is unelevated: the helper must never write the value from here.
        if !crate::win::shell::is_elevated() {
            assert_eq!(run(Job::Toggle(Toggle::Replace)), EXIT_REFUSED);
            assert_eq!(run(Job::Toggle(Toggle::Restore)), EXIT_REFUSED);
            assert_eq!(run(Job::OpenTaskManager), EXIT_REFUSED);
        }
    }

    #[test]
    fn a_missing_replacement_target_cannot_confirm_success() {
        use crate::win::replace::{Replacement, Status};

        // A path under the test binary can never exist. No registry access or helper is needed.
        let path = std::env::current_exe().unwrap().join("hypertask.exe");
        let missing = Replacement::Ours { path: format!(r#""{}""#, path.display()) }.status();
        assert_eq!(missing, Status::Missing);
        assert_eq!(Outcome::Done.verified(Toggle::Replace, Some(&missing)), Outcome::Refused);
        assert_eq!(Outcome::Done.verified(Toggle::Restore, Some(&missing)), Outcome::Refused);
    }

    #[test]
    fn a_success_message_needs_the_requested_task_manager_to_be_active() {
        use crate::win::replace::Replacement;
        let exe = std::env::current_exe().unwrap();
        let ours = Replacement::Ours { path: format!(r#""{}""#, exe.display()) }.status();
        let other = Replacement::Other { value: "other.exe".into() }.status();
        let windows = Replacement::Windows.status();
        assert_eq!(Outcome::Done.verified(Toggle::Replace, Some(&ours)), Outcome::Done);
        assert_eq!(Outcome::Done.verified(Toggle::Restore, Some(&windows)), Outcome::Done);
        assert_eq!(Outcome::Done.verified(Toggle::Replace, Some(&windows)), Outcome::Refused);
        assert_eq!(Outcome::Done.verified(Toggle::Restore, Some(&ours)), Outcome::Refused);
        for toggle in [Toggle::Replace, Toggle::Restore] {
            assert_eq!(Outcome::Done.verified(toggle, Some(&other)), Outcome::Refused);
            assert_eq!(Outcome::Done.verified(toggle, None), Outcome::Refused);
            assert_eq!(Outcome::Declined.verified(toggle, Some(&windows)), Outcome::Declined);
            assert_eq!(Outcome::Refused.verified(toggle, Some(&ours)), Outcome::Refused);
        }
    }

    #[test]
    fn exit_codes_map_to_outcomes() {
        assert_eq!(Outcome::from_exit(EXIT_OK), Outcome::Done);
        assert_eq!(Outcome::from_exit(EXIT_DECLINED), Outcome::Declined);
        assert_eq!(Outcome::from_exit(EXIT_REFUSED), Outcome::Refused);
        assert_eq!(Outcome::from_exit(7), Outcome::Refused);
    }
}

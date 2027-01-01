//! A shortcut key that opens HyperTask from anywhere, even while it is closed (issue 1): a `HyperTask.lnk` in the
//! user's Start menu carrying a Windows shortcut key. Explorer listens for the keys of Start menu shortcuts and starts
//! the program, so nothing of HyperTask's runs in the background; when HyperTask is already open, the new start hands
//! over to it and its window comes forward (`single.rs`). The file is the one place the key is kept.
//!
//! Windows only takes keys with Ctrl and Alt (and optionally Shift) for a shortcut, so that is what `Hotkey` holds.
//! Every function here touches the disk or COM: run them on a `blocking` thread.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    IPersistFile, STGM_READ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KNOWN_FOLDER_FLAG, SHCNE_CREATE, SHCNE_DELETE, SHCNF_PATHW, SHChangeNotify,
    SHGetKnownFolderPath, ShellLink,
};
use windows::core::{Interface, PCWSTR};

/// The file name of the shortcut in the Start menu's Programs folder.
const FILE_NAME: &str = "HyperTask.lnk";

// The modifier bits of a shortcut's hot key word (HOTKEYF_*), in its high byte.
const HOTKEYF_SHIFT: u8 = 0x01;
const HOTKEYF_CONTROL: u8 = 0x02;
const HOTKEYF_ALT: u8 = 0x04;

/// Ctrl+Alt, optionally Shift, and one key: a letter, a digit or F1 to F12.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub shift: bool,
    /// The virtual-key code: 'A'..='Z', '0'..='9' or VK_F1..=VK_F12.
    pub vk: u8,
}

const VK_F1: u8 = 0x70;
const VK_F12: u8 = 0x7B;

impl Hotkey {
    /// The key from what GPUI reports for a key press; `None` for a combination Windows can't use as a shortcut key.
    pub fn from_keys(ctrl: bool, alt: bool, shift: bool, win: bool, key: &str) -> Option<Self> {
        if !ctrl || !alt || win {
            return None;
        }
        let vk = key_to_vk(key)?;
        Some(Self { shift, vk })
    }

    /// The shortcut's hot key word: the virtual key in the low byte, the modifiers in the high one.
    pub fn to_word(self) -> u16 {
        let mods = HOTKEYF_CONTROL | HOTKEYF_ALT | if self.shift { HOTKEYF_SHIFT } else { 0 };
        u16::from_le_bytes([self.vk, mods])
    }

    /// The key a shortcut holds, if it is one HyperTask could have written (Ctrl+Alt, a known key).
    pub fn from_word(word: u16) -> Option<Self> {
        let [vk, mods] = word.to_le_bytes();
        let wanted = HOTKEYF_CONTROL | HOTKEYF_ALT;
        if mods & wanted != wanted || key_label(vk).is_none() {
            return None;
        }
        Some(Self { shift: mods & HOTKEYF_SHIFT != 0, vk })
    }

    /// "Ctrl+Alt+T", "Ctrl+Alt+Shift+F5": as Windows writes them in a shortcut's Properties.
    pub fn label(self) -> String {
        let key = key_label(self.vk).unwrap_or_default();
        if self.shift { format!("Ctrl+Alt+Shift+{key}") } else { format!("Ctrl+Alt+{key}") }
    }
}

/// GPUI's key names ("t", "5", "f5") to virtual-key codes.
fn key_to_vk(key: &str) -> Option<u8> {
    let lower = key.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    match bytes {
        [c @ b'a'..=b'z'] => Some(c.to_ascii_uppercase()),
        [c @ b'0'..=b'9'] => Some(*c),
        [b'f', rest @ ..] if !rest.is_empty() => {
            let n: u8 = std::str::from_utf8(rest).ok()?.parse().ok()?;
            (1..=12).contains(&n).then(|| VK_F1 + n - 1)
        }
        _ => None,
    }
}

fn key_label(vk: u8) -> Option<String> {
    match vk {
        b'A'..=b'Z' | b'0'..=b'9' => Some((vk as char).to_string()),
        VK_F1..=VK_F12 => Some(format!("F{}", vk - VK_F1 + 1)),
        _ => None,
    }
}

/// What the Start menu holds now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// No `HyperTask.lnk`.
    None,
    /// A shortcut of ours, with its key if it has one.
    Ours(Option<Hotkey>),
    /// A `HyperTask.lnk` that starts some other program: left alone.
    Other,
}

/// COM for this thread, as the shell's objects need it; undone when dropped.
struct Com(bool);

impl Com {
    fn init() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// `...\Start Menu\Programs\HyperTask.lnk` of the current user.
fn link_path() -> anyhow::Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Programs, KNOWN_FOLDER_FLAG(0), None)?;
        let dir = p.to_string();
        CoTaskMemFree(Some(p.0 as _));
        Ok(PathBuf::from(dir?).join(FILE_NAME))
    }
}

/// A shortcut starts HyperTask when its target's file name is `hypertask.exe`, wherever that file is: an update moves
/// the add-on to a new folder, and the shortcut must still count as ours to be repaired or removed.
fn is_ours(target: &Path) -> bool {
    target.file_name().is_some_and(|n| n.eq_ignore_ascii_case("hypertask.exe"))
}

/// The target and hot key of the shortcut at `path`.
fn read_link(path: &Path) -> anyhow::Result<(PathBuf, u16)> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(PCWSTR(wide(path).as_ptr()), STGM_READ)?;
        let mut buf = [0u16; 1024];
        // 4 = SLGP_RAWPATH: the path as stored, without resolving a moved target
        link.GetPath(&mut buf, std::ptr::null_mut(), 4)?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok((PathBuf::from(String::from_utf16_lossy(&buf[..len])), link.GetHotkey()?))
    }
}

/// The add-on's current folder moves with updates (42). Use it only when it leads to this copy.
pub(super) fn stable_target(exe: &Path, local: &Path) -> Option<PathBuf> {
    let addon = local.join(r"rustyfiles-addons\hypertask");
    if !is_ours(exe) || !exe.parent()?.parent()?.as_os_str().eq_ignore_ascii_case(addon.as_os_str()) {
        return None;
    }
    let current = addon.join(r"current\hypertask.exe");
    (current.canonicalize().ok()? == exe.canonicalize().ok()?).then_some(current)
}

/// Writes the shortcut to `exe` with `key`, replacing one there, and tells Explorer so it picks the key up.
fn write_link(path: &Path, exe: &Path, key: Hotkey) -> anyhow::Result<()> {
    let stable = std::env::var_os("LOCALAPPDATA").and_then(|local| stable_target(exe, Path::new(&local)));
    let exe = stable.as_deref().unwrap_or(exe);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(wide(exe).as_ptr()))?;
        if let Some(dir) = exe.parent() {
            link.SetWorkingDirectory(PCWSTR(wide(dir).as_ptr()))?;
        }
        link.SetIconLocation(PCWSTR(wide(exe).as_ptr()), 0)?;
        let description: Vec<u16> = crate::text::shortcut_description().encode_utf16().chain(Some(0)).collect();
        link.SetDescription(PCWSTR(description.as_ptr()))?;
        link.SetHotkey(key.to_word())?;
        let at = wide(path);
        link.cast::<IPersistFile>()?.Save(PCWSTR(at.as_ptr()), true)?;
        SHChangeNotify(SHCNE_CREATE, SHCNF_PATHW, Some(at.as_ptr() as _), None);
    }
    Ok(())
}

/// What the Start menu holds.
pub fn state() -> anyhow::Result<State> {
    let _com = Com::init();
    let path = link_path()?;
    if !path.exists() {
        return Ok(State::None);
    }
    let (target, word) = read_link(&path)?;
    Ok(if is_ours(&target) { State::Ours(Hotkey::from_word(word)) } else { State::Other })
}

/// Puts HyperTask in the Start menu with `key`. A `HyperTask.lnk` of another program is not replaced.
pub fn set(key: Hotkey) -> anyhow::Result<()> {
    let _com = Com::init();
    let path = link_path()?;
    if path.exists() {
        let (target, _) = read_link(&path)?;
        anyhow::ensure!(is_ours(&target), "{} starts another program", path.display());
    }
    write_link(&path, &std::env::current_exe()?, key)
}

/// Takes HyperTask's shortcut out of the Start menu, and with it the key. Another program's is left.
pub fn remove() -> anyhow::Result<()> {
    let _com = Com::init();
    let path = link_path()?;
    if !path.exists() {
        return Ok(());
    }
    let (target, _) = read_link(&path)?;
    anyhow::ensure!(is_ours(&target), "{} starts another program", path.display());
    std::fs::remove_file(&path)?;
    let at = wide(&path);
    unsafe { SHChangeNotify(SHCNE_DELETE, SHCNF_PATHW, Some(at.as_ptr() as _), None) };
    Ok(())
}

/// At start: when the shortcut is ours but its program is gone (rustyfiles installs each version of the add-on in a
/// folder of its own, so an update leaves the old path behind), it is pointed at this copy, keeping its key. A
/// shortcut whose program still exists is left as it is, so a second copy (a test build) never takes it over.
pub fn repair() -> anyhow::Result<()> {
    let _com = Com::init();
    let path = link_path()?;
    if !path.exists() {
        return Ok(());
    }
    let (target, word) = read_link(&path)?;
    if !is_ours(&target) || target.exists() {
        return Ok(());
    }
    let Some(key) = Hotkey::from_word(word) else { return Ok(()) };
    write_link(&path, &std::env::current_exe()?, key)
}

/// Whether another program holds `key` as a global hot key, found by trying to take it for a moment. A key another
/// Start menu shortcut uses is not seen this way: Explorer keeps those itself.
pub fn taken_elsewhere(key: Hotkey) -> bool {
    const PROBE_ID: i32 = 0x4854; // "HT"
    let mods = MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0 | if key.shift { MOD_SHIFT.0 } else { 0 };
    unsafe {
        if RegisterHotKey(None, PROBE_ID, HOT_KEY_MODIFIERS(mods), key.vk as u32).is_err() {
            return true;
        }
        let _ = UnregisterHotKey(None, PROBE_ID);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ctrl_alt_with_a_letter_digit_or_f_key_is_a_shortcut_key() {
        let k = |ctrl, alt, shift, key| Hotkey::from_keys(ctrl, alt, shift, false, key);
        assert_eq!(k(true, true, false, "t"), Some(Hotkey { shift: false, vk: b'T' }));
        assert_eq!(k(true, true, true, "5"), Some(Hotkey { shift: true, vk: b'5' }));
        assert_eq!(k(true, true, false, "f12"), Some(Hotkey { shift: false, vk: VK_F12 }));
        assert_eq!(k(true, false, false, "t"), None, "Windows wants Ctrl and Alt");
        assert_eq!(k(false, true, true, "t"), None);
        assert_eq!(k(true, true, false, "f13"), None);
        assert_eq!(k(true, true, false, "space"), None);
        assert_eq!(k(true, true, false, "escape"), None);
        assert_eq!(Hotkey::from_keys(true, true, false, true, "t"), None, "the Windows key is the shell's");
    }

    #[test]
    fn the_hot_key_word_is_the_key_and_its_modifiers() {
        let k = Hotkey { shift: false, vk: b'T' };
        assert_eq!(k.to_word(), 0x0654, "HOTKEYF_CONTROL | HOTKEYF_ALT in the high byte");
        assert_eq!(Hotkey { shift: true, vk: b'T' }.to_word(), 0x0754);
        for vk in (b'A'..=b'Z').chain(b'0'..=b'9').chain(VK_F1..=VK_F12) {
            for shift in [false, true] {
                let k = Hotkey { shift, vk };
                assert_eq!(Hotkey::from_word(k.to_word()), Some(k));
            }
        }
        assert_eq!(Hotkey::from_word(0), None, "a shortcut without a key");
        assert_eq!(Hotkey::from_word(0x0254), None, "Ctrl alone was not written by HyperTask");
    }

    #[test]
    fn labels_read_as_windows_writes_them() {
        assert_eq!(Hotkey { shift: false, vk: b'T' }.label(), "Ctrl+Alt+T");
        assert_eq!(Hotkey { shift: true, vk: VK_F1 + 4 }.label(), "Ctrl+Alt+Shift+F5");
    }

    #[test]
    fn a_shortcut_follows_only_the_current_installation() {
        use std::fs;
        let local = std::env::temp_dir().join(format!("hypertask-shortcut-{}", std::process::id()));
        fs::create_dir(&local).unwrap();
        let addon = local.join(r"rustyfiles-addons\hypertask");
        let exe = addon.join(r"0.3.2\hypertask.exe");
        let other = addon.join(r"0.3.1\hypertask.exe");
        for path in [&exe, &other] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"test").unwrap();
        }
        assert_eq!(stable_target(&exe, &local), None);
        let junction = std::process::Command::new("cmd")
            .current_dir(&addon)
            .args(["/d", "/c", "mklink", "/J", "current", "0.3.2"])
            .output().unwrap();
        assert!(junction.status.success());
        assert_eq!(stable_target(&exe, &local), Some(addon.join(r"current\hypertask.exe")));
        assert_eq!(stable_target(&other, &local), None);
        assert_eq!(stable_target(&exe, &local.join("portable")), None);
        fs::remove_dir(addon.join("current")).unwrap();
        fs::remove_dir_all(local).unwrap();
    }

    #[test]
    fn a_shortcut_is_ours_by_the_program_it_starts() {
        assert!(is_ours(Path::new(r"C:\Users\u\AppData\Local\rustyfiles\addons\hypertask\0.1.1\hypertask.exe")));
        assert!(is_ours(Path::new(r"D:\gone\HyperTask.EXE")));
        assert!(!is_ours(Path::new(r"C:\Windows\System32\Taskmgr.exe")));
    }
}

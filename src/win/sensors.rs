//! The sensors Windows gives to a program without a driver: the graphics card's temperature and fan (the adapter
//! performance data Task Manager reads, through the kernel-mode thunk `D3DKMTQueryAdapterInfo`), the drives'
//! temperatures (rustyfiles' disk reader), and the battery (the battery class driver's IOCTLs, the ones Windows' own
//! battery meter uses). HyperTask never installs a kernel driver, so what only a driver can read (the processor's
//! temperature, fan speeds, voltages) is not here, and the page says so instead of guessing.

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO,
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERPERFDATA,
};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::System::Power::{GUID_DEVICE_BATTERY, GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, RRF_RT_REG_QWORD,
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sensors {
    pub gpus: Vec<GpuSensor>,
    /// (the drive's model or "Disk N", its temperature when it reports one)
    pub disks: Vec<(String, Option<i32>)>,
    /// `None`: this PC has no battery.
    pub battery: Option<Battery>,
    /// Apps Windows currently marks as using the camera (issue 53).
    pub camera: Vec<DeviceUser>,
    /// Apps Windows currently marks as using the microphone (issue 53).
    pub microphone: Vec<DeviceUser>,
}

/// One app currently holding the camera or microphone, from Windows' CapabilityAccessManager registry store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceUser {
    /// Short name for display: the executable file name for desktop apps, or the package name without its publisher hash.
    pub name: String,
    /// Full path (desktop apps) or package family name (packaged apps), for tooltips.
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuSensor {
    pub name: String,
    /// Degrees Celsius; `None` when the driver does not report it.
    pub temp_c: Option<f32>,
    pub fan_rpm: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub percent: Option<u8>,
    pub on_ac: bool,
    pub charging: bool,
    /// Watts going in (positive) or out (negative) of the battery; `None` when it does not say.
    pub watts: Option<f32>,
    pub volts: Option<f32>,
    /// What the battery was built for and what it holds fully charged now, mWh.
    pub design_mwh: Option<u32>,
    pub full_mwh: Option<u32>,
    pub cycles: Option<u32>,
}

impl Battery {
    /// How much of its capacity the battery has lost, percent. `None` when either figure is missing.
    pub fn wear_percent(&self) -> Option<u8> {
        wear_percent(self.design_mwh?, self.full_mwh?)
    }
}

/// 100 minus the share of the design capacity the battery still holds, clamped to 0..=100; `None` for a zero.
fn wear_percent(design: u32, full: u32) -> Option<u8> {
    if design == 0 || full == 0 {
        return None;
    }
    Some(100u32.saturating_sub((u64::from(full) * 100 / u64::from(design)) as u32).min(100) as u8)
}

/// `D3DKMT_ADAPTER_PERFDATA.Temperature` is in tenths of a degree; zero or an absurd number means "not reported".
fn gpu_temp_c(raw: u32) -> Option<f32> {
    (raw > 0 && raw < 2000).then_some(raw as f32 / 10.0)
}

/// Everything readable without a driver. May block (the adapter and the drives are asked); call it off the window's thread.
pub fn read() -> Sensors {
    let disks = super::hwinfo::disks()
        .into_iter()
        .map(|d| {
            let name = d.model.clone().unwrap_or_else(|| format!("Disk {}", d.number));
            (name, d.health.and_then(|h| h.temp_c))
        })
        .collect();
    Sensors {
        gpus: gpus(),
        disks,
        battery: battery(),
        camera: active_capture_users("webcam"),
        microphone: active_capture_users("microphone"),
    }
}

fn gpus() -> Vec<GpuSensor> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut out: Vec<GpuSensor> = Vec::new();
    for i in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_string();
        // a card is listed once per output it drives
        if out.iter().any(|g| g.name == name) {
            continue;
        }
        let (temp_c, fan_rpm) = adapter_perf(desc.AdapterLuid).unwrap_or((None, None));
        out.push(GpuSensor { name, temp_c, fan_rpm });
    }
    out
}

/// The adapter's temperature and fan, from `KMTQAITYPE_ADAPTERPERFDATA`; `None` when the adapter cannot be opened or the
/// driver does not answer (many drivers leave the fields zero).
fn adapter_perf(luid: windows::Win32::Foundation::LUID) -> Option<(Option<f32>, Option<u32>)> {
    // SAFETY: plain thunk calls; the adapter handle is closed below, and the data buffer outlives the query.
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
        if D3DKMTOpenAdapterFromLuid(&mut open).0 != 0 {
            return None;
        }
        let mut perf = D3DKMT_ADAPTER_PERFDATA::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: (&mut perf as *mut D3DKMT_ADAPTER_PERFDATA).cast(),
            PrivateDriverDataSize: size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        let status = D3DKMTQueryAdapterInfo(&mut query);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
        if status.0 != 0 {
            return None;
        }
        Some((gpu_temp_c(perf.Temperature), (perf.FanRPM > 0).then_some(perf.FanRPM)))
    }
}

// --------------------------------------------------------------------------------------------------- the battery

const IOCTL_BATTERY_QUERY_TAG: u32 = 0x0029_4040;
const IOCTL_BATTERY_QUERY_INFORMATION: u32 = 0x0029_4044;
const IOCTL_BATTERY_QUERY_STATUS: u32 = 0x0029_404C;
const GENERIC_READ: u32 = 0x8000_0000;
/// `BATTERY_POWER_ON_LINE`, `BATTERY_CHARGING`.
const POWER_ON_LINE: u32 = 1;
const POWER_CHARGING: u32 = 4;
/// `BATTERY_UNKNOWN_RATE` and `BATTERY_UNKNOWN_CAPACITY`.
const UNKNOWN_RATE: u32 = 0x8000_0000;
const UNKNOWN: u32 = u32::MAX;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn battery() -> Option<Battery> {
    let mut sps = SYSTEM_POWER_STATUS::default();
    // SAFETY: a plain query into a valid struct.
    unsafe { GetSystemPowerStatus(&mut sps) }.ok()?;
    // 128: no system battery. 255 in the charge says "unknown".
    if sps.BatteryFlag & 128 != 0 {
        return None;
    }
    let mut b = Battery {
        percent: (sps.BatteryLifePercent <= 100).then_some(sps.BatteryLifePercent),
        on_ac: sps.ACLineStatus == 1,
        charging: sps.BatteryFlag & 8 != 0,
        ..Battery::default()
    };
    // the class driver's own report adds the rate, the voltage and the capacities
    for iface in super::hwinfo::interfaces(&GUID_DEVICE_BATTERY) {
        let Some(dev) = super::hwinfo::Device::open_with(&iface.path, GENERIC_READ) else { continue };
        let Some(tag) = dev.ioctl(IOCTL_BATTERY_QUERY_TAG, &0u32.to_le_bytes(), 4).and_then(|o| u32_at(&o, 0)) else { continue };
        if tag == 0 {
            continue;
        }
        // BATTERY_QUERY_INFORMATION { BatteryTag, InformationLevel: BatteryInformation (0), AtRate }
        let mut query = Vec::with_capacity(12);
        query.extend_from_slice(&tag.to_le_bytes());
        query.extend_from_slice(&0i32.to_le_bytes());
        query.extend_from_slice(&0u32.to_le_bytes());
        if let Some(info) = dev.ioctl(IOCTL_BATTERY_QUERY_INFORMATION, &query, 40) {
            // BATTERY_INFORMATION: Capabilities@0, DesignedCapacity@12, FullChargedCapacity@16, CycleCount@36
            let relative = u32_at(&info, 0).is_some_and(|c| c & 0x4000_0000 != 0);
            if !relative {
                b.design_mwh = u32_at(&info, 12).filter(|&v| v != 0 && v != UNKNOWN);
                b.full_mwh = u32_at(&info, 16).filter(|&v| v != 0 && v != UNKNOWN);
            }
            b.cycles = u32_at(&info, 36).filter(|&v| v != 0);
        }
        // BATTERY_WAIT_STATUS { BatteryTag, Timeout: 0, PowerState, LowCapacity, HighCapacity }
        let mut wait = Vec::with_capacity(20);
        wait.extend_from_slice(&tag.to_le_bytes());
        wait.extend_from_slice(&[0u8; 16]);
        if let Some(st) = dev.ioctl(IOCTL_BATTERY_QUERY_STATUS, &wait, 16) {
            // BATTERY_STATUS: PowerState@0, Capacity@4, Voltage@8, Rate@12 (mW, negative while discharging)
            let power = u32_at(&st, 0).unwrap_or(0);
            b.charging = power & POWER_CHARGING != 0;
            b.on_ac = b.on_ac || power & POWER_ON_LINE != 0;
            b.volts = u32_at(&st, 8).filter(|&v| v != UNKNOWN).map(|mv| mv as f32 / 1000.0);
            b.watts = u32_at(&st, 12).filter(|&v| v != UNKNOWN_RATE).map(|r| r as i32 as f32 / 1000.0);
        }
        break;
    }
    Some(b)
}

// --------------------------------------------------------------------------------------- camera and microphone

const CONSENT_STORE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

/// Windows marks an active camera or microphone session with a non-zero start FILETIME and a zero (or absent) stop
/// FILETIME. Both are updated by Windows' CapabilityAccessManager without any driver or hook (issue 53).
fn is_active_session(start: Option<u64>, stop: Option<u64>) -> bool {
    start.is_some_and(|s| s > 0) && stop.unwrap_or(0) == 0
}

/// Decodes a `NonPackaged` subkey name (`C:#Program Files#App#app.exe`) into a display name and full path.
fn non_packaged_user(encoded: &str) -> DeviceUser {
    let detail = encoded.replace('#', r"\");
    let name = detail
        .rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or(&detail)
        .to_string();
    DeviceUser { name, detail }
}

/// Formats a packaged (UWP/MSIX) subkey name (`Microsoft.WindowsCamera_8wekyb3d8bbwe`) by dropping its 13-character
/// publisher hash for display while keeping the full package family name in `detail`.
fn packaged_user(family: &str) -> DeviceUser {
    let name = match family.rsplit_once('_') {
        Some((prefix, suffix)) if !prefix.is_empty() && suffix.len() == 13 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()) => {
            prefix.to_string()
        }
        _ => family.to_string(),
    };
    DeviceUser { name, detail: family.to_string() }
}

/// Sorts active users stably by name and removes duplicate entries that appear under both HKCU and HKLM.
fn normalize_users(mut users: Vec<DeviceUser>) -> Vec<DeviceUser> {
    users.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.detail.to_ascii_lowercase().cmp(&b.detail.to_ascii_lowercase()))
    });
    users.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name) && a.detail.eq_ignore_ascii_case(&b.detail));
    users
}

fn read_qword(key: HKEY, value: &str) -> Option<u64> {
    let name = HSTRING::from(value);
    let mut raw = 0u64;
    let mut len = size_of::<u64>() as u32;
    // SAFETY: `key` is a valid open HKEY, `name` outlives the call, and `raw` holds exactly 8 bytes for REG_QWORD.
    let status = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            &name,
            RRF_RT_REG_QWORD,
            None,
            Some((&mut raw as *mut u64).cast()),
            Some(&mut len),
        )
    };
    (status == ERROR_SUCCESS && len == size_of::<u64>() as u32).then_some(raw)
}

fn open_readonly(root: HKEY, subkey: &str) -> Option<HKEY> {
    let sub = HSTRING::from(subkey);
    let mut h = HKEY::default();
    // SAFETY: `sub` outlives the call; only read-only rights are requested; callers close the returned key.
    let status = unsafe { RegOpenKeyExW(root, &sub, None, KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE, &mut h) };
    (status == ERROR_SUCCESS).then_some(h)
}

/// Enumerates immediate subkey names of an open registry key.
fn subkey_names(key: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = [0u16; 512];
    for idx in 0u32.. {
        let mut len = buf.len() as u32;
        // SAFETY: `key` is a valid open HKEY and `buf` is writable for `len` u16 units.
        let status = unsafe {
            RegEnumKeyExW(key, idx, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None)
        };
        if status == ERROR_MORE_DATA {
            continue; // a name longer than the buffer: not one of ours
        }
        // (any other error comes back for every index, as when the key is deleted meanwhile: going on would never end)
        if status != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

fn collect_capability_hive(root: HKEY, capability: &str, out: &mut Vec<DeviceUser>) {
    let base_path = format!(r"{CONSENT_STORE}\{capability}");
    let Some(base) = open_readonly(root, &base_path) else {
        return;
    };
    for name in subkey_names(base) {
        if name.eq_ignore_ascii_case("NonPackaged") {
            let Some(np) = open_readonly(base, &name) else { continue };
            for app in subkey_names(np) {
                let Some(entry) = open_readonly(np, &app) else { continue };
                let start = read_qword(entry, "LastUsedTimeStart");
                let stop = read_qword(entry, "LastUsedTimeStop");
                // SAFETY: `entry` was opened above and is not used after this call.
                unsafe { let _ = RegCloseKey(entry); }
                if is_active_session(start, stop) {
                    out.push(non_packaged_user(&app));
                }
            }
            // SAFETY: `np` was opened above and is not used after this call.
            unsafe { let _ = RegCloseKey(np); }
        } else {
            let Some(entry) = open_readonly(base, &name) else { continue };
            let start = read_qword(entry, "LastUsedTimeStart");
            let stop = read_qword(entry, "LastUsedTimeStop");
            // SAFETY: `entry` was opened above and is not used after this call.
            unsafe { let _ = RegCloseKey(entry); }
            if is_active_session(start, stop) {
                out.push(packaged_user(&name));
            }
        }
    }
    // SAFETY: `base` was opened above and is not used after this call.
    unsafe { let _ = RegCloseKey(base); }
}

/// Apps Windows currently records as using `capability` (`"webcam"` or `"microphone"`). Reads HKCU (interactive user
/// and packaged apps) and HKLM (services/elevated desktop apps), read-only and without administrator rights.
fn active_capture_users(capability: &str) -> Vec<DeviceUser> {
    let mut users = Vec::new();
    collect_capability_hive(HKEY_CURRENT_USER, capability, &mut users);
    collect_capability_hive(HKEY_LOCAL_MACHINE, capability, &mut users);
    normalize_users(users)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_battery_that_holds_less_than_it_was_built_for_is_worn() {
        assert_eq!(wear_percent(50_000, 45_000), Some(10));
        assert_eq!(wear_percent(50_000, 50_000), Some(0));
        // a battery that reports more than its design capacity is not "negatively worn"
        assert_eq!(wear_percent(50_000, 52_000), Some(0));
        assert_eq!(wear_percent(0, 45_000), None);
        assert_eq!(wear_percent(50_000, 0), None);
    }

    #[test]
    fn a_graphics_temperature_is_in_tenths_and_zero_is_not_reported() {
        assert_eq!(gpu_temp_c(655), Some(65.5));
        assert_eq!(gpu_temp_c(0), None);
        assert_eq!(gpu_temp_c(u32::MAX), None);
    }

    #[test]
    fn a_capture_session_is_active_only_with_a_start_and_no_stop() {
        assert!(is_active_session(Some(134_387_214_662_381_106), Some(0)));
        assert!(is_active_session(Some(134_387_214_662_381_106), None));
        assert!(!is_active_session(Some(134_387_214_662_381_106), Some(134_387_214_813_171_799)));
        assert!(!is_active_session(Some(0), Some(0)));
        assert!(!is_active_session(None, None));
    }

    #[test]
    fn capture_registry_keys_decode_into_readable_names() {
        let desktop = non_packaged_user("C:#Program Files#Zoom#bin#Zoom.exe");
        assert_eq!(desktop.name, "Zoom.exe");
        assert_eq!(desktop.detail, r"C:\Program Files\Zoom\bin\Zoom.exe");

        let packaged = packaged_user("Microsoft.WindowsCamera_8wekyb3d8bbwe");
        assert_eq!(packaged.name, "Microsoft.WindowsCamera");
        assert_eq!(packaged.detail, "Microsoft.WindowsCamera_8wekyb3d8bbwe");

        // an underscore that is not followed by a 13-character publisher id is kept intact
        let plain = packaged_user("custom_app");
        assert_eq!(plain.name, "custom_app");
    }

    #[test]
    fn active_capture_users_are_sorted_and_deduplicated() {
        let list = normalize_users(vec![
            non_packaged_user("C:#Program Files#Zoom#bin#Zoom.exe"),
            non_packaged_user("C:#Program Files#Audacity#Audacity.exe"),
            non_packaged_user("c:#program files#zoom#bin#zoom.exe"),
        ]);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Audacity.exe");
        assert_eq!(list[1].name, "Zoom.exe");
    }

    #[test]
    fn the_sensors_are_read_without_administrator_rights() {
        // whatever this machine has: the call must return, and a graphics card is named
        let s = read();
        eprintln!("{s:#?}");
        assert!(s.gpus.iter().all(|g| !g.name.is_empty()));
    }
}

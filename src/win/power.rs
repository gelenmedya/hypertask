//! What the machine's own meters say about its power, read without a driver or administrator rights: the
//! processor's energy counters (Windows' "Energy Meter" performance counters, fed by the Energy Metering Interface;
//! on Intel and AMD processors these are the RAPL domains) and NVIDIA's management library (`nvml.dll`, which the
//! NVIDIA driver installs) for the graphics card. Both are read once per collector pass, on the collector's thread.
//! Everything no meter covers is estimated in `crate::power`, and the page says which is which.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows::Win32::System::Performance::{
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PDH_RAW_COUNTER_ITEM_W, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetRawCounterArrayW, PdhOpenQueryW,
};
use windows::core::{HSTRING, PCSTR, PCWSTR};

/// One pass's measured figures, watts; `None` where this machine has no such meter (or on the first pass, which has
/// nothing to subtract from).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readings {
    /// The processor package (every socket's package domain added up): cores, caches, the memory controller and
    /// integrated graphics, as the processor itself counts them.
    pub cpu_package: Option<f32>,
    /// The cores alone (RAPL PP0), a part of the package.
    pub cpu_cores: Option<f32>,
    /// The integrated graphics (RAPL PP1), a part of the package.
    pub cpu_graphics: Option<f32>,
    /// The memory modules (RAPL DRAM), only where the processor meters them: most desktop processors list the
    /// domain and leave it at zero.
    pub dram: Option<f32>,
    /// Each NVIDIA card by its name, the board's power as its driver reports it.
    pub nvidia: Vec<(String, f32)>,
    /// How long the reads took, microseconds: the price of the meters, for the log and the tests.
    pub cost_us: u32,
    /// The machine has a battery (a laptop): its board, fan and adapter are estimated as a laptop's.
    pub has_battery: bool,
}

/// The meters, opened once when the collector starts.
pub struct Meters {
    emi: Option<Emi>,
    nvml: Option<Nvml>,
    has_battery: bool,
}

impl Meters {
    pub fn open() -> Meters {
        let emi = Emi::open();
        let nvml = Nvml::open();
        log::info!(
            "power meters: energy counters {}, NVIDIA management library {}",
            if emi.is_some() { "found" } else { "absent" },
            match &nvml {
                Some(n) => format!("with {} card(s)", n.devices.len()),
                None => "absent".into(),
            }
        );
        // 128 in the battery flag: no system battery (read once: a battery is not plugged in while running)
        let mut sps = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
        let has_battery = unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut sps) }.is_ok()
            && sps.BatteryFlag & 128 == 0
            && sps.BatteryFlag != 255;
        Meters { emi, nvml, has_battery }
    }

    pub fn read(&mut self) -> Readings {
        let started = Instant::now();
        let mut r = Readings { has_battery: self.has_battery, ..Readings::default() };
        if let Some(emi) = self.emi.as_mut() {
            let domains = emi.read();
            r.cpu_package = domains.package;
            r.cpu_cores = domains.cores;
            r.cpu_graphics = domains.graphics;
            r.dram = domains.dram;
        }
        if let Some(nvml) = self.nvml.as_ref() {
            r.nvidia = nvml.read();
        }
        r.cost_us = started.elapsed().as_micros().min(u32::MAX as u128) as u32;
        r
    }
}

// ------------------------------------------------------------------------------------------- the energy counters

/// A RAPL-style domain, by the end of the counter instance's name ("RAPL_Package0_PKG").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Domain {
    Package,
    Cores,
    Graphics,
    Dram,
}

/// What an instance of `\Energy Meter(*)` measures; `None` for `_Total` (a sum of the others, parts counted twice) and
/// for meters of other kinds (a laptop's rails), which are not a whole component.
fn domain(instance: &str) -> Option<Domain> {
    let lower = instance.to_ascii_lowercase();
    if !lower.starts_with("rapl_") {
        return None;
    }
    let tail = lower.rsplit('_').next()?;
    match tail {
        "pkg" => Some(Domain::Package),
        "pp0" => Some(Domain::Cores),
        "pp1" => Some(Domain::Graphics),
        "dram" => Some(Domain::Dram),
        _ => None,
    }
}

/// Watts from two readings of an energy meter: the counter is in picowatt-hours (the Energy Metering Interface's
/// unit), its time in milliseconds. `None` when time did not move or the counter went back (a reset, a wrap).
pub fn watts(energy_pwh: (i64, i64), time_ms: (i64, i64)) -> Option<f32> {
    let (de, dt) = (energy_pwh.1.checked_sub(energy_pwh.0)?, time_ms.1.checked_sub(time_ms.0)?);
    if dt <= 0 || de < 0 {
        return None;
    }
    // 1 pWh = 3.6e-9 J
    let w = de as f64 * 3.6e-9 / (dt as f64 / 1000.0);
    (w.is_finite() && w < 100_000.0).then_some(w as f32)
}

#[derive(Default)]
struct Domains {
    package: Option<f32>,
    cores: Option<f32>,
    graphics: Option<f32>,
    dram: Option<f32>,
}

struct Emi {
    query: PDH_HQUERY,
    energy: PDH_HCOUNTER,
    time: PDH_HCOUNTER,
    /// Each instance's last (energy, time).
    prev: HashMap<String, (i64, i64)>,
    /// The DRAM domain has moved at least once: a domain that stays at zero is not a meter.
    dram_moves: bool,
}

// The query is only ever used from the collector thread that made it.
unsafe impl Send for Emi {}

impl Emi {
    fn open() -> Option<Emi> {
        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: &str| {
            let mut c = PDH_HCOUNTER::default();
            (unsafe { PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut c) } == 0).then_some(c)
        };
        match (add(r"\Energy Meter(*)\Energy"), add(r"\Energy Meter(*)\Time")) {
            (Some(energy), Some(time)) => {
                let mut emi = Emi { query, energy, time, prev: HashMap::new(), dram_moves: false };
                // a meter that lists no processor domain is of no use here: drop it at once
                let first = emi.raw();
                if first.keys().any(|n| domain(n).is_some()) {
                    log::info!("energy meters: {}", first.keys().cloned().collect::<Vec<_>>().join(", "));
                    emi.prev = first;
                    Some(emi)
                } else {
                    None
                }
            }
            _ => {
                unsafe { PdhCloseQuery(query) };
                None
            }
        }
    }

    /// Every instance's raw (energy, time), by name.
    fn raw(&mut self) -> HashMap<String, (i64, i64)> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return HashMap::new();
        }
        let energy = raw_array(self.energy);
        let time = raw_array(self.time);
        energy
            .into_iter()
            .filter_map(|(name, e)| time.iter().find(|(n, _)| *n == name).map(|(_, t)| (name, (e, *t))))
            .collect()
    }

    fn read(&mut self) -> Domains {
        let now = self.raw();
        let mut d = Domains::default();
        for (name, &(e, t)) in &now {
            let Some(kind) = domain(name) else { continue };
            let Some(&(pe, pt)) = self.prev.get(name) else { continue };
            let Some(w) = watts((pe, e), (pt, t)) else { continue };
            let slot = match kind {
                Domain::Package => &mut d.package,
                Domain::Cores => &mut d.cores,
                Domain::Graphics => &mut d.graphics,
                Domain::Dram => {
                    self.dram_moves |= e != pe;
                    &mut d.dram
                }
            };
            // several sockets: their packages (and their parts) add up
            *slot = Some(slot.unwrap_or(0.0) + w);
        }
        if !self.dram_moves {
            d.dram = None;
        }
        if !now.is_empty() {
            self.prev = now;
        }
        d
    }
}

impl Drop for Emi {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// Every instance of a wildcard counter with its raw first value, by instance name.
fn raw_array(counter: PDH_HCOUNTER) -> Vec<(String, i64)> {
    let (mut size, mut count) = (0u32, 0u32);
    let status = unsafe { PdhGetRawCounterArrayW(counter, &mut size, &mut count, None) };
    if status != PDH_MORE_DATA || size == 0 {
        return Vec::new();
    }
    // the names live in the same buffer, after the items
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    let items = buf.as_mut_ptr().cast::<PDH_RAW_COUNTER_ITEM_W>();
    if unsafe { PdhGetRawCounterArrayW(counter, &mut size, &mut count, Some(items)) } != 0 {
        return Vec::new();
    }
    let items = unsafe { std::slice::from_raw_parts(items, count as usize) };
    items
        .iter()
        .filter(|i| i.RawValue.CStatus == 0)
        .take(64)
        .map(|i| (unsafe { i.szName.to_string() }.unwrap_or_default(), i.RawValue.FirstValue))
        .collect()
}

// ------------------------------------------------------------------------------------------------- NVIDIA cards

type NvmlInit = unsafe extern "C" fn() -> i32;
type NvmlCount = unsafe extern "C" fn(*mut u32) -> i32;
type NvmlHandle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type NvmlName = unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> i32;
type NvmlPower = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;

/// NVIDIA's management library, loaded at run time: a machine without an NVIDIA driver has no `nvml.dll`, and the
/// program must start all the same (and build for ARM64, where there may be none either).
struct Nvml {
    lib: HMODULE,
    shutdown: NvmlInit,
    power: NvmlPower,
    devices: Vec<(String, *mut c_void)>,
}

// The library's handles are used only from the collector thread that opened it.
unsafe impl Send for Nvml {}

impl Nvml {
    fn open() -> Option<Nvml> {
        // System32 only: the driver puts the library there; a copy beside the program or in the current folder is
        // never loaded. Older drivers kept it in NVSMI.
        let lib = unsafe { LoadLibraryExW(&HSTRING::from("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .or_else(|_| {
                let dir = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_default();
                let path = format!(r"{dir}\NVIDIA Corporation\NVSMI\nvml.dll");
                unsafe { LoadLibraryExW(&HSTRING::from(path), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
            })
            .ok()?;
        let n = Nvml::bind(lib);
        if n.is_none() {
            unsafe {
                let _ = FreeLibrary(lib);
            }
        }
        n
    }

    fn bind(lib: HMODULE) -> Option<Nvml> {
        // SAFETY: each symbol is cast to the signature nvml.h declares for it.
        unsafe {
            let sym = |name: &[u8]| GetProcAddress(lib, PCSTR(name.as_ptr()));
            let init: NvmlInit = std::mem::transmute(sym(b"nvmlInit_v2\0")?);
            let shutdown: NvmlInit = std::mem::transmute(sym(b"nvmlShutdown\0")?);
            let count: NvmlCount = std::mem::transmute(sym(b"nvmlDeviceGetCount_v2\0")?);
            let handle: NvmlHandle = std::mem::transmute(sym(b"nvmlDeviceGetHandleByIndex_v2\0")?);
            let name: NvmlName = std::mem::transmute(sym(b"nvmlDeviceGetName\0")?);
            let power: NvmlPower = std::mem::transmute(sym(b"nvmlDeviceGetPowerUsage\0")?);
            if init() != 0 {
                return None;
            }
            let mut n = 0u32;
            if count(&mut n) != 0 {
                shutdown();
                return None;
            }
            let mut devices = Vec::new();
            for i in 0..n.min(16) {
                let mut h: *mut c_void = std::ptr::null_mut();
                if handle(i, &mut h) != 0 || h.is_null() {
                    continue;
                }
                let mut buf = [0u8; 96];
                let label = if name(h, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    String::from_utf8_lossy(&buf[..end]).trim().to_string()
                } else {
                    format!("NVIDIA GPU {i}")
                };
                devices.push((label, h));
            }
            if devices.is_empty() {
                shutdown();
                return None;
            }
            Some(Nvml { lib, shutdown, power, devices })
        }
    }

    /// Each card's power now, watts; a card that does not report it (some older boards) is left out.
    fn read(&self) -> Vec<(String, f32)> {
        self.devices
            .iter()
            .filter_map(|(name, h)| {
                let mut mw = 0u32;
                // SAFETY: a handle from nvmlDeviceGetHandleByIndex_v2 of this library, still initialised.
                (unsafe { (self.power)(*h, &mut mw) } == 0).then(|| (name.clone(), mw as f32 / 1000.0))
            })
            .collect()
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            let _ = FreeLibrary(self.lib);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_meter_instances_name_their_domain() {
        assert_eq!(domain("RAPL_Package0_PKG"), Some(Domain::Package));
        assert_eq!(domain("rapl_package1_pkg"), Some(Domain::Package));
        assert_eq!(domain("RAPL_Package0_PP0"), Some(Domain::Cores));
        assert_eq!(domain("RAPL_Package0_PP1"), Some(Domain::Graphics));
        assert_eq!(domain("RAPL_Package0_DRAM"), Some(Domain::Dram));
        assert_eq!(domain("_Total"), None);
        assert_eq!(domain("VDD_CPU_CLUSTER_0"), None);
    }

    #[test]
    fn watts_come_from_picowatt_hours_over_milliseconds() {
        // 10 W for 1.5 s is 15 J = 15 / 3.6e-9 pWh
        let pwh = (15.0 / 3.6e-9) as i64;
        let w = watts((1_000, 1_000 + pwh), (9_000, 10_500)).unwrap();
        assert!((w - 10.0).abs() < 0.01, "{w}");
        // no time passed, a counter that went back, a time that went back
        assert_eq!(watts((0, 5), (7, 7)), None);
        assert_eq!(watts((10, 5), (0, 1000)), None);
        assert_eq!(watts((0, 5), (1000, 0)), None);
        // nothing used is zero watts, not \"no reading\"
        assert_eq!(watts((5, 5), (0, 1000)), Some(0.0));
    }

    #[test]
    #[ignore = "diagnostic: prints this machine's meters against the counter's own power figure"]
    fn print_live_meters() {
        use windows::Win32::System::Performance::{PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PdhGetFormattedCounterArrayW};
        let mut m = Meters::open();
        // the counter's own averaged power, mW, in a query of its own for comparison
        let mut q = PDH_HQUERY::default();
        let mut c = PDH_HCOUNTER::default();
        unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut q);
            PdhAddEnglishCounterW(q, &HSTRING::from(r"\Energy Meter(*)\Power"), 0, &mut c);
            PdhCollectQueryData(q);
        }
        let _ = m.read();
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let r = m.read();
            unsafe { PdhCollectQueryData(q) };
            let (mut size, mut count) = (0u32, 0u32);
            let mut counter = String::new();
            unsafe {
                PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
                let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
                let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) == 0 {
                    for i in std::slice::from_raw_parts(items, count as usize) {
                        counter += &format!("{}={:.0} ", i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue);
                    }
                }
            }
            println!(
                "{} pkg {:?} cores {:?} gfx {:?} dram {:?} nvidia {:?} cost {} us | counter Power (mW): {counter}",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis(),
                r.cpu_package, r.cpu_cores, r.cpu_graphics, r.dram, r.nvidia, r.cost_us
            );
        }
    }
}

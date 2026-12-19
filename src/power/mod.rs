//! The whole computer's power: each component's watts, measured where the machine has a meter for it and estimated
//! where it has none, and always marked as one or the other. A PC has no single sensor for what it takes from the
//! wall, so the total is a sum of parts of two kinds, and the page says so (`measured X W + estimated Y W`).
//!
//! What is measured (read by `win::power` on the collector's thread): the processor package (Windows' energy
//! counters, RAPL), the memory modules where the processor meters them (RAPL DRAM, rare on desktops), NVIDIA cards
//! (the driver's NVML). Everything else is an estimate from what HyperTask already knows (the processor's name and
//! load, the memory type and module count, each drive's kind and active time), with the figures and the expected
//! error written beside them. The estimates are pure functions of their inputs, run once per sample on the window's
//! thread (microseconds, no system call), and tested for bounds and monotony below.

pub mod log;
pub mod view;

use crate::snapshot::Snapshot;
use crate::text;
use crate::win::hwinfo::Hardware;

/// The bands of the stacked chart and the series the history keeps, bottom to top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Cpu,
    Gpu,
    Memory,
    Disks,
    Other,
}

impl Group {
    pub const ALL: [Group; 5] = [Group::Cpu, Group::Gpu, Group::Memory, Group::Disks, Group::Other];

    pub fn index(self) -> usize {
        Group::ALL.iter().position(|g| *g == self).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            Group::Cpu => text::card_cpu(),
            Group::Gpu => text::card_gpu(),
            Group::Memory => text::card_memory(),
            Group::Disks => text::power_disks(),
            Group::Other => text::power_other(),
        }
    }
}

/// Where a component's figure comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Measured,
    Estimated,
    /// Already inside another measured figure (integrated graphics inside the processor package): listed, not added.
    Included,
}

/// One line of the breakdown.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub group: Group,
    pub name: String,
    pub watts: f32,
    pub source: Source,
    /// Where the figure comes from, or how it was estimated and how far off it may be: the line's tooltip.
    pub how: String,
}

/// The machine's power at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Breakdown {
    pub parts: Vec<Part>,
    /// The measured parts added up, and the estimated ones.
    pub measured: f32,
    pub estimated: f32,
    /// What the components take, direct current (`measured + estimated`).
    pub dc: f32,
    /// `dc` through the assumed power supply efficiency: what the computer would take from the wall.
    pub wall: f32,
    /// The efficiency assumed for `wall`, 0..1.
    pub efficiency: f32,
    /// Each group's watts, in `Group::ALL` order.
    pub groups: [f32; 5],
    /// The USB devices' declared maximum, watts, when it has been read: an upper bound, shown apart.
    pub usb_declared: Option<f32>,
}

/// The share of the USB devices' declared maximum counted in the total. A device declares the most it may draw
/// (a mouse 100 mA, a keyboard with lights 500 mA) and draws a fraction of it most of the time; a quarter is a guess
/// on the side of too much, and marked as an estimate. The declared maximum is shown apart as an upper bound.
pub const USB_SHARE: f32 = 0.25;

/// The processor's voltage regulators lose about this share of what the processor takes (90 % efficient), and the
/// power supply delivers it all the same: the package counter measures after the regulators.
pub const VRM_LOSS: f32 = 0.10;

/// A desktop's board without the processor: chipset, controllers, audio, lighting, the regulators' standby.
pub const DESKTOP_BOARD_W: f32 = 25.0;
/// Fans and a liquid cooler's pump, together: HyperTask cannot count them without a driver.
pub const DESKTOP_FANS_W: f32 = 6.0;
pub const DESKTOP_NETWORK_W: f32 = 2.0;
/// A laptop's board, fan and wireless together.
pub const LAPTOP_BOARD_W: f32 = 6.0;

/// The power supply's rating assumed for the efficiency curve, watts (a desktop's is not readable).
pub const ASSUMED_PSU_W: f32 = 750.0;

// ------------------------------------------------------------------------------------------------- the processor

/// What the processor's name says about its power: its class's rated power (TDP, watts), how far above it it may
/// boost, and whether it is a mobile part. Read from the brand string Windows reports (CPUID), so any model of a known
/// family lands in a class without a table of every model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuClass {
    pub tdp: f32,
    /// The highest sustained boost as a multiple of `tdp` (Intel's PL2 / PL1, AMD's PPT / TDP).
    pub boost: f32,
    pub mobile: bool,
}

/// The model's suffix letters ("12900K" gives "k", "7950X3D" "x3d", "155H" "h"): the token after the family's
/// name that starts with a digit, its letters after the last digit.
fn model_suffix(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let token = lower
        .split(|c: char| c.is_whitespace() || c == '-' || c == '(' || c == ')')
        .filter(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.len() >= 3)
        // a frequency ("3.20ghz") or a generation ("12th") is not a model number
        .find(|t| !t.contains("ghz") && !t.ends_with("th") && !t.ends_with("nd") && !t.ends_with("rd") && !t.ends_with("st"))?;
    let end = token.rfind(|c: char| c.is_ascii_digit())?;
    // "7950x3d": the letters after the first run of digits, digits included after it
    let first_letter = token.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(token.len());
    Some(if first_letter < token.len() { token[first_letter..].to_string() } else { token[end + 1..].to_string() })
}

pub fn cpu_class(name: &str, cores: u32) -> CpuClass {
    let lower = name.to_ascii_lowercase();
    let by_cores = (cores as f32 * 7.0).clamp(15.0, 125.0);
    let desktop = |tdp: f32, boost: f32| CpuClass { tdp, boost, mobile: false };
    let mobile = |tdp: f32, boost: f32| CpuClass { tdp, boost, mobile: true };
    if lower.contains("xeon") || lower.contains("epyc") || lower.contains("threadripper") {
        return desktop((cores as f32 * 6.5).clamp(65.0, 350.0), 1.2);
    }
    if lower.contains("snapdragon") || lower.contains("qualcomm") {
        return mobile(23.0, 1.8);
    }
    let suffix = model_suffix(&lower).unwrap_or_default();
    let amd = lower.contains("amd") || lower.contains("ryzen");
    match suffix.as_str() {
        "ks" => desktop(150.0, 1.7),
        "k" | "kf" => desktop(125.0, 1.93),
        "x3d" => desktop(120.0, 1.35),
        "x" | "xt" if amd => desktop(if cores >= 12 { 170.0 } else { 105.0 }, 1.35),
        "x" | "xe" => desktop(165.0, 1.2),
        "hx" => mobile(55.0, 2.9),
        "h" | "hk" | "hs" => mobile(if suffix == "hs" { 35.0 } else { 45.0 }, 2.5),
        "p" => mobile(28.0, 2.3),
        "u" => mobile(15.0, 3.0),
        "y" => mobile(7.0, 2.5),
        "v" => mobile(17.0, 2.0),
        "t" | "te" => desktop(35.0, 3.0),
        // Intel's mobile parts of 2019-2021 name their graphics tier instead ("1165G7")
        s if s.len() == 2 && s.starts_with('g') && s.ends_with(|c: char| c.is_ascii_digit()) => mobile(28.0, 1.8),
        "ge" => desktop(35.0, 1.5),
        "g" | "f" | "" => desktop(65.0, if amd { 1.35 } else { 2.3 }),
        _ => desktop(by_cores, 1.5),
    }
}

/// The processor's power estimated from its class, its load (0..1) and its speed as a multiple of its base speed:
/// an idle floor, plus the rest of its rated power in proportion to the load, scaled by the speed to the power 2.2
/// (dynamic power goes with frequency times voltage squared, and the voltage rises with the frequency). Capped at
/// the class's boost limit. Expected error about ±30 %, more at a full boost, where the limits a board sets decide.
pub fn cpu_estimate(class: CpuClass, load: f32, speed: f32) -> f32 {
    // a desktop's floor: what this machine's i9-12900K (125 W class) drew with Windows and a few servers idle was
    // 15-20 W; a mobile part sleeps its cores far deeper
    let idle = if class.mobile { class.tdp * 0.05 + 0.5 } else { class.tdp * 0.1 + 3.0 };
    let load = if load.is_finite() { load.clamp(0.0, 1.0) } else { 0.0 };
    let speed = if speed.is_finite() && speed > 0.0 { speed.clamp(0.3, 2.5) } else { 1.0 };
    let w = idle + (class.tdp - idle) * load * speed.powf(2.2);
    w.clamp(idle, class.tdp * class.boost)
}

// ------------------------------------------------------------------------------------------- memory and drives

/// Watts per module idle and busy by memory type. DDR5 modules carry their own power controller (PMIC); this
/// machine's (2 × DDR5, read by HWiNFO from the PMICs) drew 1–2 W each idle and up to 4.4 W.
pub fn module_watts(kind: Option<&str>) -> (f32, f32) {
    match kind {
        Some("DDR5") => (2.0, 4.5),
        Some("DDR4") => (1.5, 3.0),
        Some("DDR3") => (2.0, 3.5),
        Some(k) if k.starts_with("LPDDR") => (0.3, 1.0),
        _ => (2.0, 4.0),
    }
}

/// Watts idle and busy by the kind of drive Task Manager names (`hwinfo::Disk::kind`); `None` for a virtual disk,
/// which is a file on another drive and takes nothing of its own.
pub fn drive_watts(kind: Option<&str>, model: Option<&str>) -> Option<(f32, f32)> {
    let virtual_disk = model.is_some_and(|m| m.to_ascii_lowercase().contains("virtual"));
    match kind {
        _ if virtual_disk => None,
        Some(k) if k.contains("NVMe") => Some((1.0, 6.0)),
        Some(k) if k.starts_with("HDD") => Some((4.5, 7.5)),
        Some(k) if k.contains("USB") || k == "Removable" => Some((0.5, 2.5)),
        Some(_) => Some((0.5, 3.0)),
        None => Some((0.5, 3.0)),
    }
}

/// Between idle and busy by the share of time busy (0..=100).
pub fn blend((idle, busy): (f32, f32), active_percent: f32) -> f32 {
    let a = if active_percent.is_finite() { (active_percent / 100.0).clamp(0.0, 1.0) } else { 0.0 };
    idle + (busy - idle) * a
}

/// A graphics card without a meter: its class by the size of its memory (bigger cards draw more), idle to busy by
/// its load. Expected error about ±50 %.
pub fn gpu_estimate(dedicated: u64, load_percent: f32) -> f32 {
    let gb = dedicated as f32 / (1024.0 * 1024.0 * 1024.0);
    let top = match gb {
        g if g <= 4.5 => 75.0,
        g if g <= 8.5 => 150.0,
        g if g <= 12.5 => 200.0,
        g if g <= 16.5 => 260.0,
        _ => 300.0,
    };
    blend((10.0, top), load_percent)
}

/// An integrated graphics adapter (it lives inside the processor and its power is in the processor's figure): one
/// with little memory of its own.
pub fn is_integrated(dedicated: u64) -> bool {
    dedicated <= 1024 * 1024 * 1024
}

// ---------------------------------------------------------------------------------------- the power supply

/// The efficiency of an 80 PLUS Gold-like power supply at a share of its rating (0..), piecewise linear through
/// typical points: 80 % at 5 % load, 85 % at 10 %, 88 % at 20 %, 90 % at 50 %, 87 % at full load.
pub fn psu_efficiency(load: f32) -> f32 {
    const CURVE: [(f32, f32); 6] = [(0.0, 0.70), (0.05, 0.80), (0.10, 0.85), (0.20, 0.88), (0.50, 0.90), (1.00, 0.87)];
    let load = if load.is_finite() { load.max(0.0) } else { 0.0 };
    for w in CURVE.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if load <= x1 {
            return y0 + (y1 - y0) * (load - x0) / (x1 - x0);
        }
    }
    CURVE[CURVE.len() - 1].1
}

/// A laptop's power adapter is taken as 88 % efficient whatever the load.
pub const ADAPTER_EFFICIENCY: f32 = 0.88;

// ------------------------------------------------------------------------------------------------- the whole

/// The breakdown for one snapshot. `hw` is `None` until the hardware has been read: the measured parts are there
/// from the first sample, the estimates of what needs the hardware come with it.
pub fn estimate(snap: &Snapshot, hw: Option<&Hardware>, usb: Option<&crate::win::usb::UsbPower>) -> Breakdown {
    let p = &snap.power;
    let mut parts: Vec<Part> = Vec::new();
    let load = snap.cpu_total / 100.0;

    // the processor
    let cpu_name = hw.and_then(|h| h.cpu.name.clone()).unwrap_or_else(|| text::card_cpu().to_string());
    let cpu_w = match p.cpu_package {
        Some(w) => {
            parts.push(Part { group: Group::Cpu, name: cpu_name, watts: w, source: Source::Measured, how: text::how_rapl().into() });
            Some(w)
        }
        None => hw.map(|h| {
            let class = cpu_class(h.cpu.name.as_deref().unwrap_or(""), h.cpu.cores);
            let speed = match (snap.devices.cpu_mhz, h.cpu.base_mhz) {
                (Some(now), Some(base)) if base > 0 => now as f32 / base as f32,
                _ => 1.0,
            };
            let w = cpu_estimate(class, load, speed);
            parts.push(Part { group: Group::Cpu, name: cpu_name, watts: w, source: Source::Estimated, how: text::how_cpu_estimate(class.tdp) });
            w
        }),
    };

    // the graphics: each adapter Windows lists, NVIDIA cards by their driver's figure
    let mut nvidia: Vec<&(String, f32)> = p.nvidia.iter().collect();
    if let Some(h) = hw {
        for g in &h.gpus {
            if let Some(i) = nvidia.iter().position(|(n, _)| n.eq_ignore_ascii_case(&g.name)) {
                let (_, w) = nvidia.remove(i);
                parts.push(Part { group: Group::Gpu, name: g.name.clone(), watts: *w, source: Source::Measured, how: text::how_nvml().into() });
            } else if is_integrated(g.dedicated) {
                parts.push(Part {
                    group: Group::Gpu,
                    name: g.name.clone(),
                    watts: p.cpu_graphics.unwrap_or(0.0),
                    source: Source::Included,
                    how: text::how_integrated().into(),
                });
            } else {
                let w = gpu_estimate(g.dedicated, snap.devices.gpu.unwrap_or(0.0));
                parts.push(Part { group: Group::Gpu, name: g.name.clone(), watts: w, source: Source::Estimated, how: text::how_gpu_estimate().into() });
            }
        }
    }
    // cards the driver knows and Windows' adapter list did not name (or the hardware not read yet)
    for (name, w) in nvidia {
        parts.push(Part { group: Group::Gpu, name: name.clone(), watts: *w, source: Source::Measured, how: text::how_nvml().into() });
    }

    if let Some(h) = hw {
        // the memory
        let modules = h.memory.slots_used.filter(|&n| n > 0).unwrap_or(2);
        let kind = h.memory.kind;
        let name = text::memory_modules(modules, kind.unwrap_or("RAM"));
        match p.dram {
            Some(w) => parts.push(Part { group: Group::Memory, name, watts: w, source: Source::Measured, how: text::how_dram().into() }),
            None => {
                let (idle, busy) = module_watts(kind);
                let w = modules as f32 * blend((idle, busy), load * 100.0);
                parts.push(Part { group: Group::Memory, name, watts: w, source: Source::Estimated, how: text::how_memory(idle, busy) });
            }
        }
        // the drives, by their active time now
        for d in &snap.devices.disks {
            let info = h.disks.iter().find(|x| x.number == d.number);
            let model = info.and_then(|x| x.model.clone());
            let name = crate::app::device_label(crate::app::Device::Disk(d.number), Some(snap))
                + &model.as_deref().map(|m| format!(" · {m}")).unwrap_or_default();
            match drive_watts(info.and_then(|x| x.kind.as_deref()), model.as_deref()) {
                Some(range) => parts.push(Part {
                    group: Group::Disks,
                    name,
                    watts: blend(range, d.active),
                    source: Source::Estimated,
                    how: text::how_drive(range.0, range.1),
                }),
                None => parts.push(Part { group: Group::Disks, name, watts: 0.0, source: Source::Included, how: text::how_virtual().into() }),
            }
        }
        // the rest of the machine
        let fixed = |name: &str, w: f32, parts: &mut Vec<Part>| {
            parts.push(Part { group: Group::Other, name: name.into(), watts: w, source: Source::Estimated, how: text::how_fixed(w) })
        };
        if p.has_battery {
            fixed(text::power_board_laptop(), LAPTOP_BOARD_W, &mut parts);
        } else {
            fixed(text::power_board(), DESKTOP_BOARD_W, &mut parts);
            fixed(text::power_fans(), DESKTOP_FANS_W, &mut parts);
            fixed(text::power_network(), DESKTOP_NETWORK_W, &mut parts);
        }
        if let Some(cpu) = cpu_w {
            parts.push(Part {
                group: Group::Other,
                name: text::power_vrm().into(),
                watts: cpu * VRM_LOSS,
                source: Source::Estimated,
                how: text::how_vrm().into(),
            });
        }
    }
    let usb_declared = usb.map(|u| u.declared_w);
    if let Some(u) = usb.filter(|u| u.declared_w > 0.0) {
        parts.push(Part {
            group: Group::Other,
            name: text::power_usb(u.devices),
            watts: u.declared_w * USB_SHARE,
            source: Source::Estimated,
            how: text::how_usb(u.declared_w, u.asleep),
        });
    }
    finish(parts, usb_declared, p.has_battery)
}

/// The sums, the groups and the wall figure of a list of parts.
pub fn finish(parts: Vec<Part>, usb_declared: Option<f32>, laptop: bool) -> Breakdown {
    let mut b = Breakdown { usb_declared, ..Breakdown::default() };
    for part in &parts {
        let w = if part.watts.is_finite() { part.watts.max(0.0) } else { 0.0 };
        match part.source {
            Source::Measured => b.measured += w,
            Source::Estimated => b.estimated += w,
            Source::Included => continue,
        }
        b.groups[part.group.index()] += w;
    }
    b.dc = b.measured + b.estimated;
    b.efficiency = if laptop { ADAPTER_EFFICIENCY } else { psu_efficiency(b.dc / ASSUMED_PSU_W) };
    b.wall = if b.efficiency > 0.0 { b.dc / b.efficiency } else { b.dc };
    b.parts = parts;
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_names_land_in_their_class() {
        let c = |n: &str, cores| cpu_class(n, cores);
        assert_eq!(c("12th Gen Intel(R) Core(TM) i9-12900K", 16).tdp, 125.0);
        assert_eq!(c("13th Gen Intel(R) Core(TM) i9-13900KS", 24).tdp, 150.0);
        assert_eq!(c("Intel(R) Core(TM) i5-12400F", 6).tdp, 65.0);
        assert_eq!(c("Intel(R) Core(TM) i7-1165G7 @ 2.80GHz", 4), CpuClass { tdp: 28.0, boost: 1.8, mobile: true });
        assert!(c("Intel(R) Core(TM) i7-10510U CPU @ 1.80GHz", 4).mobile);
        assert_eq!(c("Intel(R) Core(TM) i7-10510U CPU @ 1.80GHz", 4).tdp, 15.0);
        assert_eq!(c("Intel(R) Core(TM) Ultra 7 155H", 16).tdp, 45.0);
        assert_eq!(c("Intel(R) Core(TM) Ultra 7 258V", 8).tdp, 17.0);
        assert_eq!(c("AMD Ryzen 9 7950X3D 16-Core Processor", 16).tdp, 120.0);
        assert_eq!(c("AMD Ryzen 9 7950X 16-Core Processor", 16).tdp, 170.0);
        assert_eq!(c("AMD Ryzen 5 5600X 6-Core Processor", 6).tdp, 105.0);
        assert_eq!(c("AMD Ryzen 5 5600G with Radeon Graphics", 6).tdp, 65.0);
        assert_eq!(c("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", 8).tdp, 35.0);
        assert!(c("Snapdragon(R) X Elite - X1E78100 - Qualcomm(R) Oryon(TM) CPU", 12).mobile);
        assert_eq!(c("AMD EPYC 7763 64-Core Processor", 64).tdp, 350.0);
        // a name nothing is known about: by its cores
        assert_eq!(c("Some Future CPU 9000Z", 8).tdp, 56.0);
        assert_eq!(c("", 2).tdp, 65.0);
    }

    #[test]
    fn the_processor_estimate_rises_with_load_and_speed_and_stays_in_bounds() {
        for class in [cpu_class("i9-12900K", 16), cpu_class("i7-10510U", 4), cpu_class("Ryzen 5 5600G", 6)] {
            let idle = cpu_estimate(class, 0.0, 1.0);
            assert!(idle > 0.0 && idle < class.tdp * 0.2, "{class:?}: idle {idle}");
            let mut prev = idle;
            for i in 1..=20 {
                let w = cpu_estimate(class, i as f32 / 20.0, 1.0);
                assert!(w >= prev, "{class:?}: not monotone in load at {i}");
                prev = w;
            }
            assert!((cpu_estimate(class, 1.0, 1.0) - class.tdp).abs() < 0.01, "full load at base speed is the class's power");
            let mut prev = 0.0;
            for i in 0..=25 {
                let w = cpu_estimate(class, 0.5, 0.3 + i as f32 * 0.1);
                assert!(w >= prev, "{class:?}: not monotone in speed");
                prev = w;
            }
            // never below the idle floor nor above the boost limit, whatever comes in
            for (l, s) in [(1.0, 9.0), (5.0, 5.0), (-1.0, 1.0), (f32::NAN, f32::NAN), (1.0, f32::INFINITY)] {
                let w = cpu_estimate(class, l, s);
                assert!(w.is_finite() && w >= idle - 0.001 && w <= class.tdp * class.boost + 0.001, "{class:?} {l} {s}: {w}");
            }
        }
    }

    #[test]
    fn drives_and_memory_have_figures_by_kind() {
        assert_eq!(drive_watts(Some("SSD (NVMe)"), Some("KINGSTON SKC3000D2048G")), Some((1.0, 6.0)));
        assert_eq!(drive_watts(Some("HDD"), None), Some((4.5, 7.5)));
        assert_eq!(drive_watts(Some("SSD (USB)"), None), Some((0.5, 2.5)));
        assert_eq!(drive_watts(None, Some("Arsenal Virtual")), None);
        assert_eq!(drive_watts(None, None), Some((0.5, 3.0)));
        assert_eq!(blend((1.0, 6.0), 0.0), 1.0);
        assert_eq!(blend((1.0, 6.0), 100.0), 6.0);
        assert_eq!(blend((1.0, 6.0), 250.0), 6.0);
        assert_eq!(blend((1.0, 6.0), f32::NAN), 1.0);
        assert_eq!(module_watts(Some("DDR5")), (2.0, 4.5));
        assert_eq!(module_watts(Some("LPDDR5")), (0.3, 1.0));
        assert!(gpu_estimate(16 << 30, 100.0) > gpu_estimate(8 << 30, 100.0));
        assert!(gpu_estimate(8 << 30, 50.0) > gpu_estimate(8 << 30, 0.0));
        assert!(is_integrated(128 << 20) && !is_integrated(8 << 30));
    }

    #[test]
    fn the_supply_curve_is_bounded_and_peaks_near_half_load() {
        assert!((psu_efficiency(0.5) - 0.90).abs() < 1e-6);
        assert!((psu_efficiency(0.2) - 0.88).abs() < 1e-6);
        assert!(psu_efficiency(0.02) < psu_efficiency(0.1));
        assert!(psu_efficiency(3.0) == 0.87 && psu_efficiency(-1.0) == 0.70 && psu_efficiency(f32::NAN) == 0.70);
        for i in 0..200 {
            let e = psu_efficiency(i as f32 / 100.0);
            assert!((0.7..=0.9).contains(&e));
        }
    }

    fn part(group: Group, watts: f32, source: Source) -> Part {
        Part { group, name: String::new(), watts, source, how: String::new() }
    }

    #[test]
    fn the_total_is_measured_plus_estimated_and_included_parts_are_not_counted() {
        let b = finish(
            vec![
                part(Group::Cpu, 20.0, Source::Measured),
                part(Group::Gpu, 10.0, Source::Measured),
                part(Group::Gpu, 3.0, Source::Included),
                part(Group::Memory, 4.0, Source::Estimated),
                part(Group::Other, 33.0, Source::Estimated),
                part(Group::Disks, f32::NAN, Source::Estimated),
            ],
            Some(8.0),
            false,
        );
        assert_eq!((b.measured, b.estimated, b.dc), (30.0, 37.0, 67.0));
        assert_eq!(b.groups, [20.0, 10.0, 4.0, 0.0, 33.0]);
        assert!(b.wall > b.dc && b.wall < b.dc / 0.7);
        assert_eq!(b.usb_declared, Some(8.0));
        // a laptop's adapter
        let l = finish(vec![part(Group::Cpu, 8.8, Source::Measured)], None, true);
        assert!((l.wall - 10.0).abs() < 0.01);
    }
}

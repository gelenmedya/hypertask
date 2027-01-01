//! Number formatting for the UI: binary units as Task Manager shows them, and the language's decimal separator.

use crate::{i18n, text};

const KB: f64 = 1024.0;
const MB: f64 = KB * 1024.0;
const GB: f64 = MB * 1024.0;

fn comma(s: String) -> String {
    if i18n::decimal_comma() { s.replace('.', ",") } else { s }
}

/// A number written with the language's decimal separator.
pub fn decimal(s: String) -> String {
    comma(s)
}

pub fn bytes(n: u64) -> String {
    let v = n as f64;
    if v >= GB {
        comma(format!("{:.2} {}", v / GB, text::unit_gb()))
    } else if v >= MB {
        comma(format!("{:.1} {}", v / MB, text::unit_mb()))
    } else if v >= KB {
        format!("{:.0} {}", v / KB, text::unit_kb())
    } else {
        format!("{n} {}", text::unit_b())
    }
}

pub fn rate(bps: u64) -> String {
    if bps == 0 {
        return format!("0 {}{}", text::unit_mb(), text::per_second());
    }
    let v = bps as f64;
    if v >= MB {
        comma(format!(
            "{:.1} {}{}",
            v / MB,
            text::unit_mb(),
            text::per_second()
        ))
    } else {
        comma(format!(
            "{:.1} {}{}",
            (v / KB).max(0.1),
            text::unit_kb(),
            text::per_second()
        ))
    }
}

/// Memory as the Performance page heads it: "9,2 / 13,9 ГБ".
pub fn used_of_total(used: u64, total: u64) -> String {
    comma(format!(
        "{:.1} / {:.1} {}",
        used as f64 / GB,
        total as f64 / GB,
        text::unit_gb()
    ))
}

/// Network traffic in bits per second, decimal units as Task Manager shows it: "0 Kbps", "8.4 Mbps", "1.2 Gbps".
pub fn bits(bps: u64) -> String {
    let v = bps as f64;
    if v >= 1e9 {
        comma(format!("{:.1} {}", v / 1e9, text::unit_gbps()))
    } else if v >= 1e6 {
        comma(format!("{:.1} {}", v / 1e6, text::unit_mbps()))
    } else if (1..1000).contains(&bps) {
        format!("<1 {}", text::unit_kbps())
    } else {
        format!("{:.0} {}", v / 1e3, text::unit_kbps())
    }
}

/// The processors' speed: "3.41 GHz".
pub fn ghz(mhz: u32) -> String {
    comma(format!("{:.2} {}", mhz as f64 / 1000.0, text::unit_ghz()))
}

/// Up time as Task Manager writes it: days:hours:minutes:seconds, "3:04:05:06".
pub fn uptime(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3_600 % 24, secs / 60 % 60, secs % 60);
    format!("{d}:{h:02}:{m:02}:{s:02}")
}

/// "12.3%" in English; languages that write a decimal comma also put a space before the sign ("12,3 %").
pub fn percent(p: f32) -> String {
    if i18n::decimal_comma() { comma(format!("{:.1} %", p)) } else { format!("{:.1}%", p) }
}

/// Watts: one decimal below 10 W, whole watts above ("4.2 W", "187 W").
pub fn watts(w: f32) -> String {
    let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
    if w < 10.0 { comma(format!("{w:.1} {}", text::unit_w())) } else { format!("{w:.0} {}", text::unit_w()) }
}

/// Energy: watt-hours up to a kilowatt-hour, then kilowatt-hours ("35.2 Wh", "1.84 kWh").
pub fn energy(wh: f64) -> String {
    let wh = if wh.is_finite() { wh.max(0.0) } else { 0.0 };
    if wh >= 1000.0 {
        comma(format!("{:.2} {}", wh / 1000.0, text::unit_kwh()))
    } else if wh >= 100.0 {
        format!("{wh:.0} {}", text::unit_wh())
    } else {
        comma(format!("{wh:.1} {}", text::unit_wh()))
    }
}

/// A span of recorded time: "7 h 12 min", "45 min".
pub fn span(secs: f32) -> String {
    let m = if secs.is_finite() { (secs.max(0.0) / 60.0).round() as u64 } else { 0 };
    match (m / 60, m % 60) {
        (0, m) => text::minutes_only(m),
        (h, 0) => text::hours_only(h),
        (h, m) => text::hours_minutes(h, m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests never call i18n::init, so they see English.

    #[test]
    fn bytes_pick_the_unit() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(2048), "2 KB");
        assert_eq!(bytes(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
        assert_eq!(bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[test]
    fn rates_never_round_activity_to_zero() {
        assert_eq!(rate(0), "0 MB/s");
        assert_eq!(rate(10), "0.1 KB/s");
        assert_eq!(rate(3 * 1024 * 1024), "3.0 MB/s");
    }

    #[test]
    fn used_of_total_in_gigabytes() {
        let gb = 1024 * 1024 * 1024;
        assert_eq!(used_of_total(9 * gb + gb / 5, 14 * gb - gb / 10), "9.2 / 13.9 GB");
        assert_eq!(used_of_total(0, 0), "0.0 / 0.0 GB");
    }

    #[test]
    fn small_network_transfers_do_not_look_idle() {
        assert_eq!(bits(0), "0 Kbps");
        for bps in [1, 8, 480, 500, 999] {
            assert_eq!(bits(bps), "<1 Kbps", "{bps} bits per second");
        }
        assert_eq!(bits(1000), "1 Kbps");
    }

    #[test]
    fn bits_speed_and_uptime() {
        assert_eq!(bits(0), "0 Kbps");
        assert_eq!(bits(8_400_000), "8.4 Mbps");
        assert_eq!(bits(1_250_000_000), "1.2 Gbps");
        assert_eq!(ghz(3410), "3.41 GHz");
        assert_eq!(uptime(3 * 86_400 + 4 * 3_600 + 5 * 60 + 6), "3:04:05:06");
        assert_eq!(uptime(59), "0:00:00:59");
    }

    #[test]
    fn percent_in_english() {
        assert_eq!(percent(12.34), "12.3%");
    }

    #[test]
    fn watts_energy_and_spans_are_written_for_people() {
        assert_eq!(watts(4.24), "4.2 W");
        assert_eq!(watts(187.4), "187 W");
        assert_eq!(watts(f32::NAN), "0.0 W");
        assert_eq!(energy(35.24), "35.2 Wh");
        assert_eq!(energy(512.0), "512 Wh");
        assert_eq!(energy(1840.0), "1.84 kWh");
        assert_eq!(span(45.0 * 60.0), "45 min");
        assert_eq!(span((7 * 3600 + 12 * 60) as f32), "7 h 12 min");
        assert_eq!(span(86_400.0), "24 h");
    }
}

//! The power history: each minute's aggregates (seconds covered, and per series the sum, the sum of squares, the
//! least and the most), kept for a day and a bit and written to a small file in HyperTask's folder, so the last
//! hour's and the last day's figures survive a restart.
//!
//! HyperTask only records while its collector runs (the window shown, see `collector::Tier`), so a minute holds the
//! seconds that were recorded and no more: energy is counted over the recorded time only, and the page says how much
//! of the hour or the day that was. A sample stands for the seconds since the one before it (a second while the
//! window is shown, five while it is hidden but still collecting), so a mean and σ are time-weighted.
//!
//! The file is a fixed header and then one fixed-size record per minute, appended as each minute ends: a write is
//! 200 bytes once a minute, never the whole file. It is read once at start, merged, cut to what is kept and written
//! again whole only when it has grown to twice that (or was damaged), so it stays under about 600 KB. A file of
//! another version, a damaged record or a torn last record costs only themselves.

use std::collections::VecDeque;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use super::Group;

/// The series a minute keeps: the five groups of the stacked chart, the components' total, the wall estimate, and
/// the measured part of the total.
pub const SERIES: usize = 8;
pub const DC: usize = 5;
pub const WALL: usize = 6;
pub const MEASURED: usize = 7;

/// How many minutes are kept: a day and an hour, so \"the last 24 hours\" is always whole.
pub const KEEP_MINUTES: u32 = 25 * 60;
/// A sample more than this after the one before it starts a gap: it counts only its own second.
pub const MAX_STEP_SECS: f32 = 6.0;

const MAGIC: &[u8; 8] = b"HTPOWER1";
const RECORD: usize = 4 + 4 + SERIES * 24;

/// One series' minute: watt-seconds, watt²-seconds, and the least and most watts seen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Agg {
    pub sum: f64,
    pub sumsq: f64,
    pub min: f32,
    pub max: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Minute {
    /// Minutes since 1970 (UTC).
    pub minute: u32,
    /// Seconds of it that were recorded.
    pub secs: f32,
    pub series: [Agg; SERIES],
}

impl Minute {
    pub fn new(minute: u32) -> Minute {
        Minute { minute, secs: 0.0, series: [Agg::default(); SERIES] }
    }

    /// A sample of `values` watts standing for `dt` seconds.
    pub fn add(&mut self, values: &[f32; SERIES], dt: f32) {
        let first = self.secs == 0.0;
        let dt = dt as f64;
        for (a, &v) in self.series.iter_mut().zip(values) {
            let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
            a.sum += v as f64 * dt;
            a.sumsq += (v as f64) * (v as f64) * dt;
            a.min = if first { v } else { a.min.min(v) };
            a.max = if first { v } else { a.max.max(v) };
        }
        self.secs += dt as f32;
    }

    /// The same minute recorded twice (a run that ended and one that started within it): both count.
    pub fn merge(&mut self, other: &Minute) {
        if other.secs <= 0.0 {
            return;
        }
        let first = self.secs <= 0.0;
        for (a, b) in self.series.iter_mut().zip(&other.series) {
            a.sum += b.sum;
            a.sumsq += b.sumsq;
            a.min = if first { b.min } else { a.min.min(b.min) };
            a.max = if first { b.max } else { a.max.max(b.max) };
        }
        self.secs += other.secs;
    }

    fn to_bytes(&self) -> [u8; RECORD] {
        let mut b = [0u8; RECORD];
        b[0..4].copy_from_slice(&self.minute.to_le_bytes());
        b[4..8].copy_from_slice(&self.secs.to_le_bytes());
        for (i, a) in self.series.iter().enumerate() {
            let at = 8 + i * 24;
            b[at..at + 8].copy_from_slice(&a.sum.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&a.sumsq.to_le_bytes());
            b[at + 16..at + 20].copy_from_slice(&a.min.to_le_bytes());
            b[at + 20..at + 24].copy_from_slice(&a.max.to_le_bytes());
        }
        b
    }

    /// A record read back; `None` for one that cannot be right (no time, more than two minutes in a minute, a value
    /// that is not a number or is negative), so a damaged record is dropped instead of poisoning a day's figures.
    fn from_bytes(b: &[u8]) -> Option<Minute> {
        let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let f32_at = |at: usize| f32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let f64_at = |at: usize| f64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        if b.len() < RECORD {
            return None;
        }
        let m = Minute {
            minute: u32_at(0),
            secs: f32_at(4),
            series: std::array::from_fn(|i| {
                let at = 8 + i * 24;
                Agg { sum: f64_at(at), sumsq: f64_at(at + 8), min: f32_at(at + 16), max: f32_at(at + 20) }
            }),
        };
        let sane = m.minute > 0
            && m.secs.is_finite()
            && m.secs > 0.0
            && m.secs <= 120.0
            && m.series.iter().all(|a| {
                a.sum.is_finite() && a.sumsq.is_finite() && a.min.is_finite() && a.max.is_finite() && a.sum >= 0.0 && a.min >= 0.0 && a.max >= a.min
            });
        sane.then_some(m)
    }
}

/// One series over a span of minutes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SeriesStats {
    /// Watt-hours over the recorded time.
    pub energy_wh: f64,
    /// Time-weighted mean and standard deviation of the samples, watts.
    pub mean: f32,
    pub sigma: f32,
    pub min: f32,
    pub max: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// The span asked for and how much of it was recorded, seconds.
    pub span_secs: f32,
    pub recorded_secs: f32,
    pub series: [SeriesStats; SERIES],
}

impl Stats {
    pub fn of<'a>(minutes: impl Iterator<Item = &'a Minute>, span_minutes: u32) -> Stats {
        let mut secs = 0.0f64;
        let mut acc = [Agg::default(); SERIES];
        let mut first = true;
        for m in minutes.filter(|m| m.secs > 0.0) {
            secs += m.secs as f64;
            for (a, b) in acc.iter_mut().zip(&m.series) {
                a.sum += b.sum;
                a.sumsq += b.sumsq;
                a.min = if first { b.min } else { a.min.min(b.min) };
                a.max = if first { b.max } else { a.max.max(b.max) };
            }
            first = false;
        }
        let series = std::array::from_fn(|i| {
            let a = acc[i];
            if secs <= 0.0 {
                return SeriesStats::default();
            }
            let mean = a.sum / secs;
            let var = (a.sumsq / secs - mean * mean).max(0.0);
            SeriesStats { energy_wh: a.sum / 3600.0, mean: mean as f32, sigma: var.sqrt() as f32, min: a.min, max: a.max }
        });
        Stats { span_secs: span_minutes as f32 * 60.0, recorded_secs: secs as f32, series }
    }
}

/// The values of one sample in series order, from a breakdown.
pub fn values_of(b: &super::Breakdown) -> [f32; SERIES] {
    let mut v = [0.0; SERIES];
    for g in Group::ALL {
        v[g.index()] = b.groups[g.index()];
    }
    v[DC] = b.dc;
    v[WALL] = b.wall;
    v[MEASURED] = b.measured;
    v
}

/// The minutes in memory: the finished ones, oldest first, and the one being recorded.
#[derive(Clone, Debug, Default)]
pub struct PowerLog {
    done: VecDeque<Minute>,
    current: Option<Minute>,
}

impl PowerLog {
    /// A sample at `unix_secs` standing for `dt` seconds. Returns the minute that just ended, if this sample began a
    /// new one, for the file.
    pub fn add(&mut self, unix_secs: u64, values: &[f32; SERIES], dt: f32) -> Option<Minute> {
        let minute = (unix_secs / 60) as u32;
        let ended = match &self.current {
            Some(c) if c.minute != minute => self.current.take(),
            _ => None,
        };
        if let Some(e) = &ended {
            self.push_done(e.clone());
        }
        let dt = if dt.is_finite() && dt > 0.0 { dt.min(MAX_STEP_SECS) } else { 1.0 };
        self.current.get_or_insert_with(|| Minute::new(minute)).add(values, dt);
        self.prune(minute);
        ended
    }

    /// Only the part of this minute recorded in this run needs appending when the program ends.
    pub fn unwritten(&self) -> Option<&Minute> {
        self.current.as_ref()
    }

    /// The chart needs the whole minute, including any part saved before a restart.
    pub fn current(&self) -> Option<Minute> {
        let mut minute = self.current.clone()?;
        if let Some(saved) = self.done.iter().rev().find(|m| m.minute == minute.minute) {
            minute.merge(saved);
        }
        Some(minute)
    }

    fn push_done(&mut self, m: Minute) {
        match self.done.iter_mut().find(|d| d.minute == m.minute) {
            Some(d) => d.merge(&m),
            None => {
                self.done.push_back(m);
                // a clock set back can bring an older minute: keep them in order
                if self.done.len() > 1 && self.done[self.done.len() - 2].minute > self.done[self.done.len() - 1].minute {
                    self.done.make_contiguous().sort_by_key(|d| d.minute);
                }
            }
        }
    }

    /// What the file held from earlier runs, merged with what this run has recorded meanwhile.
    pub fn merge_loaded(&mut self, loaded: Vec<Minute>) {
        for m in loaded {
            // Merging a saved part into the live minute would append it again at rollover or exit.
            self.push_done(m);
        }
    }

    fn prune(&mut self, now_minute: u32) {
        let oldest = now_minute.saturating_sub(KEEP_MINUTES);
        while self.done.front().is_some_and(|m| m.minute < oldest) {
            self.done.pop_front();
        }
    }

    /// The last `span` minutes up to `now_minute`, the current one included.
    pub fn stats(&self, now_minute: u32, span: u32) -> Stats {
        let from = now_minute.saturating_sub(span.saturating_sub(1));
        Stats::of(self.done.iter().chain(self.current.iter()).filter(|m| m.minute >= from && m.minute <= now_minute), span)
    }

    /// The mean of series `i` in each of the last `span` minutes up to `now_minute`, oldest first; `None` for a minute
    /// with nothing recorded (the program was not running), so a chart can leave it empty instead of drawing a zero.
    pub fn per_minute(&self, now_minute: u32, span: u32, i: usize) -> Vec<Option<f32>> {
        let from = now_minute.saturating_sub(span.saturating_sub(1));
        let mut out = vec![None; span as usize];
        for m in self.done.iter().chain(self.current().iter()) {
            if m.minute >= from && m.minute <= now_minute && m.secs > 0.0 {
                out[(m.minute - from) as usize] = Some((m.series[i].sum / m.secs as f64) as f32);
            }
        }
        out
    }

    #[cfg(test)]
    pub fn minutes(&self) -> usize {
        self.done.len() + usize::from(self.current.is_some())
    }
}

// ----------------------------------------------------------------------------------------------------- the file

/// `%APPDATA%\\hypertask\\power-history.bin`, or in `$HYPERTASK_CONFIG_DIR` for a test copy.
pub fn path() -> Option<PathBuf> {
    crate::state::config_dir().map(|d| d.join("power-history.bin"))
}

/// Reads the file: the minutes of the last `KEEP_MINUTES` before `now_minute`, merged, oldest first. A file that grew
/// to twice that, or held anything it should not, is written again whole with only what is kept. A missing or
/// foreign file is no history. Runs off the window's thread.
pub fn load(path: &Path, now_minute: u32) -> Vec<Minute> {
    let mut bytes = Vec::new();
    if std::fs::File::open(path).and_then(|mut f| f.read_to_end(&mut bytes)).is_err() {
        return Vec::new();
    }
    let ours = bytes.len() >= MAGIC.len() && &bytes[..MAGIC.len()] == MAGIC;
    let body = if ours { &bytes[MAGIC.len()..] } else { &[][..] };
    let records = body.len() / RECORD;
    let mut damaged = !ours || body.len() % RECORD != 0;
    let oldest = now_minute.saturating_sub(KEEP_MINUTES);
    let mut kept: Vec<Minute> = Vec::new();
    for chunk in body.as_chunks::<RECORD>().0 {
        match Minute::from_bytes(chunk) {
            Some(m) if m.minute >= oldest && m.minute <= now_minute.saturating_add(1) => match kept.iter_mut().find(|k| k.minute == m.minute) {
                Some(k) => k.merge(&m),
                None => kept.push(m),
            },
            Some(_) => {}
            None => damaged = true,
        }
    }
    kept.sort_by_key(|m| m.minute);
    if (damaged || records > 2 * KEEP_MINUTES as usize)
        && let Err(e) = rewrite(path, &kept)
    {
        log::warn!("could not rewrite the power history: {e}");
    }
    kept
}

/// The file written whole: to a temporary file beside it, then moved into place.
pub fn rewrite(path: &Path, minutes: &[Minute]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("bin.tmp");
    let mut out = Vec::with_capacity(MAGIC.len() + minutes.len() * RECORD);
    out.extend_from_slice(MAGIC);
    for m in minutes {
        out.extend_from_slice(&m.to_bytes());
    }
    std::fs::write(&tmp, &out)?;
    std::fs::rename(&tmp, path)
}

/// Minutes added at the end of the file (the header first, when the file is new). Runs off the window's thread.
pub fn append(path: &Path, minutes: &[Minute]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    let mut out = Vec::with_capacity(MAGIC.len() + minutes.len() * RECORD);
    if f.metadata()?.len() == 0 {
        out.extend_from_slice(MAGIC);
    }
    for m in minutes {
        out.extend_from_slice(&m.to_bytes());
    }
    f.write_all(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(w: f32) -> [f32; SERIES] {
        [w; SERIES]
    }

    #[test]
    fn mean_sigma_energy_min_and_max_of_a_minute() {
        let mut m = Minute::new(1);
        // 30 s at 10 W and 30 s at 20 W: mean 15 W, σ 5 W, 0.25 Wh
        for i in 0..60 {
            m.add(&vals(if i < 30 { 10.0 } else { 20.0 }), 1.0);
        }
        let s = Stats::of([m].iter(), 60);
        let d = s.series[DC];
        assert_eq!(s.recorded_secs, 60.0);
        assert!((d.mean - 15.0).abs() < 1e-4 && (d.sigma - 5.0).abs() < 1e-4, "{d:?}");
        assert!((d.energy_wh - 0.25).abs() < 1e-9);
        assert_eq!((d.min, d.max), (10.0, 20.0));
        // a constant has no spread
        let mut c = Minute::new(1);
        for _ in 0..60 {
            c.add(&vals(123.4), 1.0);
        }
        assert!(Stats::of([c].iter(), 60).series[0].sigma < 1e-2);
    }

    #[test]
    fn samples_are_weighted_by_the_time_they_stand_for() {
        // a hidden window samples every 5 s: one 5-second sample at 100 W against five 1-second ones at 0 W
        let mut m = Minute::new(1);
        m.add(&vals(100.0), 5.0);
        for _ in 0..5 {
            m.add(&vals(0.0), 1.0);
        }
        let s = Stats::of([m].iter(), 1).series[0];
        assert!((s.mean - 50.0).abs() < 1e-4 && (s.sigma - 50.0).abs() < 1e-3, "{s:?}");
        assert!((s.energy_wh - 500.0 / 3600.0).abs() < 1e-9);
    }

    #[test]
    fn energy_and_coverage_count_only_the_recorded_time() {
        let mut log = PowerLog::default();
        // ten minutes recorded out of the last hour, at 100 W
        let t0 = 1_800_000_000u64;
        for s in 0..600u64 {
            log.add(t0 + s, &vals(100.0), 1.0);
        }
        let now = ((t0 + 599) / 60) as u32;
        let hour = log.stats(now, 60);
        assert!((hour.recorded_secs - 600.0).abs() < 1e-3);
        assert_eq!(hour.span_secs, 3600.0);
        assert!((hour.series[DC].energy_wh - 100.0 * 600.0 / 3600.0).abs() < 1e-6, "{:?}", hour.series[DC]);
        assert!((hour.series[DC].mean - 100.0).abs() < 1e-4);
        // nothing recorded: no figures, not zeros pretending to be a measurement
        assert_eq!(PowerLog::default().stats(now, 60), Stats { span_secs: 3600.0, ..Stats::default() });
    }

    #[test]
    fn a_new_minute_hands_the_last_one_over_and_old_minutes_are_dropped() {
        let mut log = PowerLog::default();
        assert!(log.add(120, &vals(1.0), 1.0).is_none());
        assert!(log.add(150, &vals(1.0), 1.0).is_none());
        let ended = log.add(180, &vals(1.0), 1.0).expect("minute 2 ended");
        assert_eq!((ended.minute, ended.secs), (2, 2.0));
        // a long gap is never counted whole: a step is at most MAX_STEP_SECS
        log.add(400, &vals(1.0), 220.0);
        assert_eq!(log.current().unwrap().secs, MAX_STEP_SECS);
        // a day and an hour later the first minutes are gone
        log.add(120 + (KEEP_MINUTES as u64 + 5) * 60, &vals(1.0), 1.0);
        assert!(log.done.iter().all(|m| m.minute >= 2 + 5));
        assert!(log.minutes() <= KEEP_MINUTES as usize + 1);
    }

    #[test]
    fn each_minute_has_its_mean_and_a_minute_not_recorded_has_none() {
        let mut log = PowerLog::default();
        // minute 10 at 100 W for 30 s, minute 12 at 40 W
        for s in 0..30 {
            log.add(600 + s, &vals(100.0), 1.0);
        }
        log.add(720, &vals(40.0), 1.0);
        let v = log.per_minute(12, 4, DC);
        assert_eq!(v, vec![None, Some(100.0), None, Some(40.0)]);
    }

    #[test]
    fn a_minute_recorded_twice_counts_both_parts() {
        let mut a = Minute::new(9);
        a.add(&vals(10.0), 20.0);
        let mut b = Minute::new(9);
        b.add(&vals(30.0), 10.0);
        a.merge(&b);
        assert_eq!(a.secs, 30.0);
        assert_eq!((a.series[0].min, a.series[0].max), (10.0, 30.0));
        let mut log = PowerLog::default();
        log.add(9 * 60 + 1, &vals(50.0), 1.0);
        log.merge_loaded(vec![a.clone()]);
        assert_eq!(log.current().unwrap().secs, 31.0);
    }

    #[test]
    fn a_restart_in_the_same_minute_appends_only_the_new_samples() {
        let dir = std::env::temp_dir().join(format!("hypertask-power-restart-{}", std::process::id()));
        let file = dir.join("power-history.bin");
        let mut saved = Minute::new(9);
        saved.add(&vals(10.0), 20.0);
        for load_first in [false, true] {
            std::fs::create_dir(&dir).unwrap();
            rewrite(&file, std::slice::from_ref(&saved)).unwrap();
            let mut panel = crate::power::view::PowerPanel::default();
            // The first live sample and the background read can arrive in either order.
            if load_first {
                panel.loaded(load(&file, 9), 541);
            }
            panel.log.add(541, &vals(30.0), 1.0);
            if !load_first {
                panel.loaded(load(&file, 9), 541);
            }
            let chart = panel.log.per_minute(9, 1, DC);
            let stats = panel.log.stats(9, 60);
            let tail = panel.tail();
            let ended = panel.log.add(600, &vals(40.0), 1.0).unwrap();
            append(&file, std::slice::from_ref(&ended)).unwrap();
            let reloaded = load(&file, 10);
            std::fs::remove_file(&file).unwrap();
            std::fs::remove_dir(&dir).unwrap();
            assert_eq!(reloaded[0].secs, 21.0);
            assert_eq!(reloaded[0].series[DC].sum, 230.0);
            assert_eq!(chart, [Some(230.0 / 21.0)]);
            assert_eq!(stats.recorded_secs, 21.0);
            assert_eq!(stats.series[DC].energy_wh, 230.0 / 3600.0);
            assert_eq!(tail, [ended], "quitting and a minute ending write the same new samples");
        }
    }

    #[test]
    fn the_file_round_trips_and_damage_costs_only_itself() {
        let dir = std::env::temp_dir().join(format!("hypertask-power-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("power-history.bin");
        let now = 10_000u32;
        let mut ms = Vec::new();
        for i in 0..5 {
            let mut m = Minute::new(now - 4 + i);
            m.add(&vals(10.0 + i as f32), 60.0);
            ms.push(m);
        }
        append(&file, &ms[..3]).unwrap();
        append(&file, &ms[3..]).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().len() as usize, MAGIC.len() + 5 * RECORD, "one header");
        assert_eq!(load(&file, now), ms);
        // a torn last record (a crash half-way through a write) and a record of nonsense
        let mut bytes = std::fs::read(&file).unwrap();
        let mut bad = ms[0].to_bytes();
        bad[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        bytes.extend_from_slice(&bad);
        bytes.extend_from_slice(&[1, 2, 3]);
        std::fs::write(&file, &bytes).unwrap();
        assert_eq!(load(&file, now), ms, "the good minutes survive");
        assert_eq!(std::fs::metadata(&file).unwrap().len() as usize, MAGIC.len() + 5 * RECORD, "rewritten clean");
        // a file of something else is no history, and is replaced
        std::fs::write(&file, b"not a power history at all").unwrap();
        assert!(load(&file, now).is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), MAGIC.to_vec());
        // minutes older than a day and an hour are not loaded
        rewrite(&file, &ms).unwrap();
        assert_eq!(load(&file, now + KEEP_MINUTES - 2).len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_stays_bounded() {
        let dir = std::env::temp_dir().join(format!("hypertask-power-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("power-history.bin");
        let now = 100_000u32;
        // three days of minutes appended without a restart in between
        let all: Vec<Minute> = (0..3 * 1440)
            .map(|i| {
                let mut m = Minute::new(now - 3 * 1440 + 1 + i);
                m.add(&vals(1.0), 60.0);
                m
            })
            .collect();
        append(&file, &all).unwrap();
        let kept = load(&file, now);
        assert_eq!(kept.len(), KEEP_MINUTES as usize + 1);
        let size = std::fs::metadata(&file).unwrap().len() as usize;
        assert_eq!(size, MAGIC.len() + kept.len() * RECORD);
        assert!(size < 2 * (KEEP_MINUTES as usize) * RECORD);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

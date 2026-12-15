//! The background collector: one thread that refreshes system data on a fixed interval and
//! publishes immutable snapshots. Nothing here runs on the UI thread, so a slow system call
//! (a hung process, a handle we cannot open) delays the next snapshot, never the window.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::snapshot::{ProcInfo, ProcKey, Snapshot};
use crate::win::{appinfo, disketw, netetw, pdh, sysproc};

/// The pace while the window is on screen: a snapshot a second.
pub const INTERVAL: Duration = Duration::from_secs(1);
/// The pace while the window is hidden but something still needs the numbers (history, rules, the tray icon).
const HIDDEN_INTERVAL: Duration = Duration::from_secs(5);
/// How often a collector that is not collecting looks again whether the window came back, so it is never a second
/// late by more than this. The look is one cheap `EnumWindows` pass.
const WAKE_POLL: Duration = Duration::from_secs(1);
/// The window does not exist yet when the collector starts: it counts as shown for this long, so the first
/// snapshots are not held back by the window's own start-up.
const STARTUP_GRACE: Duration = Duration::from_secs(5);

/// The collector is in its Sleep tier: no snapshots come on purpose. The window's stale-data check reads this so a
/// minimized window is not redrawn every second to warn about numbers nobody is waiting for.
static ASLEEP: AtomicBool = AtomicBool::new(false);

pub fn asleep() -> bool {
    ASLEEP.load(Ordering::Relaxed)
}

/// How hard the collector works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// The window is on screen: every second.
    Visible,
    /// Hidden (minimized or closed to the tray), but a feature wants the numbers: every 5 seconds.
    Hidden,
    /// Hidden and nothing wants the numbers: no collection at all, only a look for the window.
    Sleep,
}

impl Tier {
    pub fn choose(window_shown: bool, background_need: bool) -> Tier {
        match (window_shown, background_need) {
            (true, _) => Tier::Visible,
            (false, true) => Tier::Hidden,
            (false, false) => Tier::Sleep,
        }
    }

    fn interval(self) -> Option<Duration> {
        match self {
            Tier::Visible => Some(INTERVAL),
            Tier::Hidden => Some(HIDDEN_INTERVAL),
            Tier::Sleep => None,
        }
    }
}

/// What the collector does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Collect and publish.
    Collect,
    /// Collect and throw the result away: after a sleep the counters' last values are old, so the first pass would
    /// show an average over the whole sleep as the current load. The pass after it is a proper second.
    Prime,
    Wait(Duration),
}

/// The timing of the collector as a pure state machine, so the tiers can be tested without a window or a clock.
struct Pacer {
    started: Instant,
    last: Option<Instant>,
    slept: bool,
}

impl Pacer {
    fn new(now: Instant) -> Self {
        Self { started: now, last: None, slept: false }
    }

    fn step(&mut self, window_shown: bool, background_need: bool, now: Instant) -> Step {
        let shown = window_shown || now.saturating_duration_since(self.started) < STARTUP_GRACE;
        let Some(interval) = Tier::choose(shown, background_need).interval() else {
            self.slept = true;
            return Step::Wait(WAKE_POLL);
        };
        let Some(last) = self.last else {
            return Step::Collect;
        };
        if std::mem::take(&mut self.slept) {
            return Step::Prime;
        }
        let due = last + interval;
        if now >= due { Step::Collect } else { Step::Wait((due - now).min(WAKE_POLL)) }
    }

    /// A pass that began at `at` is done (published or primed).
    fn collected(&mut self, at: Instant) {
        self.last = Some(at);
    }
}

/// Starts the collector thread. The channel holds at most a couple of snapshots: when the UI
/// falls behind, new snapshots are dropped rather than queued, so it always catches up to
/// fresh data instead of replaying stale ones. The thread ends when the receiver is dropped.
pub fn spawn() -> mpsc::Receiver<Arc<Snapshot>> {
    let (mut tx, rx) = mpsc::channel::<Arc<Snapshot>>(1);
    // The Processes menu tells the collector the remembered rules changed over this handoff, when its save
    // lands; the collector never stats the file, so a slow or roaming profile cannot stall a pass.
    let rules_rx = crate::rules::channel();
    thread::Builder::new()
        .name("hypertask-collector".into())
        .spawn(move || {
            let mut state = Collector::new(rules_rx);
            let mut pacer = Pacer::new(Instant::now());
            loop {
                let started = Instant::now();
                let step = pacer.step(appinfo::own_window_shown(), state.background_need, started);
                ASLEEP.store(matches!(step, Step::Wait(_)) && pacer.slept, Ordering::Relaxed);
                let publish = match step {
                    Step::Wait(d) => {
                        thread::sleep(d);
                        continue;
                    }
                    Step::Collect => true,
                    Step::Prime => false,
                };
                // A panic inside one pass (a bug or an odd process) must not kill data collection.
                match catch_unwind(AssertUnwindSafe(|| state.collect())) {
                    Ok(snap) if publish => match tx.try_send(Arc::new(snap)) {
                        Ok(()) => {}
                        Err(e) if e.is_full() => log::debug!("UI is behind, snapshot dropped"),
                        Err(_) => break, // the window is gone
                    },
                    Ok(_) => log::debug!("window shown again: counters primed"),
                    Err(_) => {
                        log::error!("collection pass panicked; starting over with a fresh state");
                        state = Collector::new(crate::rules::channel());
                    }
                }
                pacer.collected(started);
            }
        })
        .expect("spawn collector thread");
    rx
}

struct Collector {
    /// The previous pass's counters, for turning totals into rates. A process is matched by PID and creation time,
    /// so a reused PID starts from zero instead of inheriting another process's numbers.
    prev: HashMap<ProcKey, (u64, u64, u64)>,
    /// Executable paths, read once per process: opening a process is the slow part.
    paths: HashMap<ProcKey, Option<Arc<PathBuf>>>,
    /// Descriptions by program: many processes share one (a browser's dozens), and each is read once.
    descriptions: HashMap<Arc<PathBuf>, Option<Arc<str>>>,
    windir: PathBuf,
    prev_system: Option<(u64, u64, u64)>,
    last_refresh: Option<Instant>,
    buf: Vec<u64>,
    counters: Option<pdh::Counters>,
    /// The per-process network trace runs: only as administrator.
    net: bool,
    /// Something (the history store, rules, the tray icon) wants numbers while the window is hidden. Nothing does
    /// yet: a hidden window then stops the collection altogether.
    background_need: bool,
    /// Per-app rules from `rules.toml`, read once at start and replaced when the menu's save lands.
    rules: crate::rules::RuleBook,
    /// The menu's saves, taken once a pass; its slot is shared with `crate::rules` for the app's lifetime.
    rules_rx: crate::rules::RulesRx,
    /// Leak hints over the passes this collector has seen.
    leaks: crate::leaks::LeakWatch,
    /// The per-process disk I/O trace runs: only as administrator.
    disk: bool,
}

impl Collector {
    fn new(rules_rx: crate::rules::RulesRx) -> Self {
        let elevated = crate::win::shell::is_elevated();
        Self {
            prev: HashMap::new(),
            paths: HashMap::new(),
            descriptions: HashMap::new(),
            windir: std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from),
            prev_system: None,
            last_refresh: None,
            buf: Vec::new(),
            counters: pdh::Counters::open(),
            net: elevated
                && netetw::start()
                    .map_err(|e| log::warn!("per-process network traffic: {e}"))
                    .is_ok(),
            disk: elevated
                && disketw::start()
                    .map_err(|e| log::warn!("per-process disk I/O: {e}"))
                    .is_ok(),
            background_need: false,
            rules: crate::rules::RuleBook::new(crate::rules::saved().unwrap_or_else(crate::rules::loaded)),
            rules_rx,
            leaks: crate::leaks::LeakWatch::new(),
            disk: elevated
                && disketw::start()
                    .map_err(|e| log::warn!("per-process disk I/O: {e}"))
                    .is_ok(),
        }
    }

    /// Apply the remembered per-app rules. A process whose rule is not on it yet is planned again, at a
    /// pace that slows after the first few refusals (see `RuleBook`), so a starting process gets its rule
    /// promptly and a permanent refusal costs little; a refusal is logged once per process. A rule that
    /// applied is not put on again until its program's rule changes. Priority first: efficiency mode sets
    /// the idle class itself, so it goes last and wins. Opening a process per unapplied match is the
    /// collector's existing cost class.
    fn apply_rules(&mut self, procs: &[ProcInfo]) {
        if let Some(rules) = crate::rules::take(&self.rules_rx) {
            self.rules.set_rules(rules);
        }
        if self.rules.is_empty() {
            return;
        }
        let rows: Vec<(ProcKey, &str)> = procs.iter().map(|p| (p.key(), p.name.as_str())).collect();
        for (key, rule) in self.rules.plan(&rows) {
            let mut failed: Option<String> = None;
            if let Some(priority) = rule.priority
                && let Err(e) = crate::win::process::set_priority(key, priority.into())
            {
                failed = Some(format!("priority: {e}"));
            }
            if rule.efficiency
                && let Err(e) = crate::win::process::set_efficiency(key, true)
            {
                failed = Some(match failed {
                    Some(prior) => format!("{prior}; efficiency: {e}"),
                    None => format!("efficiency: {e}"),
                });
            }
            // logged once per process per rule: a refusal that never ends (an elevated or
            // protected process of the same name) must not write a line a second for as long
            // as it lives; the book slows its retry to once in thirty passes after a few
            match failed {
                None => self.rules.done(key, rule),
                Some(why) => {
                    if self.rules.refused(key, &rule) {
                        log::warn!("the rule for {} could not be applied to pid {}: {why}", rule.name, key.pid);
                    }
                }
            }
        }
    }

    fn collect(&mut self) -> Snapshot {
        let started = Instant::now();
        let disk_active = self.disk && disketw::is_active();
        let raw = if disk_active {
            match sysproc::processes_and_threads(&mut self.buf) {
                Ok((r, threads_map)) => {
                    disketw::update_threads(threads_map);
                    r
                }
                Err(e) => {
                    log::warn!("reading the process list failed: {e}");
                    Vec::new()
                }
            }
        } else {
            match sysproc::processes(&mut self.buf) {
                Ok(r) => r,
                Err(e) => {
                    log::warn!("reading the process list failed: {e}");
                    Vec::new()
                }
            }
        };
        let system = sysproc::system_times();
        let (mem_total, mem_avail) = sysproc::memory().unwrap_or_default();
        let devices = self.counters.as_mut().map(|c| c.sample()).unwrap_or_default();
        let commit = sysproc::commit_and_cache();
        let windows = appinfo::window_pids();
        let net = self.net.then(netetw::take);
        log::debug!("{}", device_summary(&devices));
        let disk = disk_active.then(disketw::take);

        // I/O counters are totals; turn the difference since the previous pass into a rate.
        let now = Instant::now();
        let secs = self
            .last_refresh
            .map(|t| now.duration_since(t).as_secs_f64())
            .filter(|s| *s > 0.05);
        self.last_refresh = Some(now);

        // Kernel time includes idle time, so kernel + user is every core's wall time: a process's share of it is its
        // share of the whole machine, which is what the CPU column shows.
        let (busy, machine) = match (self.prev_system, system) {
            (Some((pi, pk, pu)), Some((i, k, u))) => {
                let machine = (k + u).saturating_sub(pk + pu);
                (machine.saturating_sub(i.saturating_sub(pi)), machine)
            }
            _ => (0, 0),
        };
        self.prev_system = system;
        let share = |ticks: u64| {
            if machine == 0 {
                0.0
            } else {
                (ticks as f64 / machine as f64 * 100.0).clamp(0.0, 100.0) as f32
            }
        };

        let mut prev = HashMap::with_capacity(raw.len());
        let mut threads = 0u32;
        let mut handles = 0u32;
        let mut procs = Vec::with_capacity(raw.len());
        let mut leak_rows = Vec::with_capacity(raw.len());
        for r in raw {
            let key = ProcKey {
                pid: r.pid,
                start_time: r.create_time,
            };
            threads = threads.saturating_add(r.threads);
            handles = handles.saturating_add(r.handles);
            let (cpu_ticks, read_bytes, write_bytes) = match self.prev.get(&key) {
                Some(&(c, rd, wr)) => (
                    r.cpu_time.saturating_sub(c),
                    r.read_bytes.saturating_sub(rd),
                    r.write_bytes.saturating_sub(wr),
                ),
                None => (0, 0, 0),
            };
            prev.insert(key, (r.cpu_time, r.read_bytes, r.write_bytes));
            let per_sec = |bytes: u64| secs.map_or(0, |s| (bytes as f64 / s) as u64);
            // Idle and System own no executable file.
            let exe = if r.pid <= 4 {
                None
            } else {
                self.paths
                    .entry(key)
                    .or_insert_with(|| sysproc::image_path(r.pid).map(Arc::new))
                    .clone()
            };
            let description = exe.as_ref().and_then(|e| {
                self.descriptions
                    .entry(e.clone())
                    .or_insert_with(|| appinfo::file_description(e).map(Arc::from))
                    .clone()
            });
            // Idle and System have no program file but are not services: Task Manager lists them as Windows'.
            let windows_component = appinfo::is_windows_component(exe.as_deref().map(|p| p.as_path()), &self.windir);
            leak_rows.push(crate::leaks::Obs {
                key,
                pid: r.pid,
                parent: r.parent,
                start_time: r.create_time,
                cpu_time: r.cpu_time,
                handles: r.handles,
                exe: exe.clone(),
            });
            procs.push(ProcInfo {
                pid: r.pid,
                parent: r.parent,
                name: r.name,
                description,
                has_window: windows.contains(&r.pid),
                // Only idle-priority processes can be in efficiency mode, and the few there are asked. Where Windows
                // can't tell (Windows 10), the idle priority efficiency mode sets is taken as the sign.
                efficiency: r.base_priority == 4
                    && r.pid > 4
                    && crate::win::process::in_efficiency_mode(r.pid).unwrap_or(true),
                windows_component,
                exe,
                start_time: r.create_time,
                // The idle process's "CPU" is the unused share of the machine; as in Task Manager's Processes tab it
                // is not shown as load (a red 95 % on it would read as a busy process).
                cpu: if r.pid == 0 { 0.0 } else { share(cpu_ticks) },
                memory: r.private_ws,
                gpu: devices.gpu_by_pid.get(&r.pid).copied().unwrap_or(0.0),
                net_bps: net.as_ref().map(|m| match (m.get(&r.pid), secs) {
                    (Some((sent, received)), Some(s)) => ((sent + received) as f64 * 8.0 / s) as u64,
                    _ => 0,
                }),
                io_bps: per_sec(read_bytes.saturating_add(write_bytes)),
                io_read_bps: per_sec(read_bytes),
                io_write_bps: per_sec(write_bytes),
                handles: r.handles,
                page_faults: r.page_faults,
                private_bytes: r.private_bytes,
                pagefile_bytes: r.pagefile_bytes,
                threads: r.threads,
                base_priority: r.base_priority,
                // Set from the whole pass below, once every process is known.
                leak: None,
                disk_bps: disk.as_ref().map(|m| match (m.get(&r.pid), secs) {
                    (Some(&bytes), Some(s)) => (bytes as f64 / s) as u64,
                    _ => 0,
                }),
            });
        }
        self.paths.retain(|k, _| prev.contains_key(k));
        // programs no process runs any more
        let live: std::collections::HashSet<&Arc<PathBuf>> = procs.iter().filter_map(|p| p.exe.as_ref()).collect();
        self.descriptions.retain(|k, _| live.contains(k));
        self.prev = prev;
        self.apply_rules(&procs);

        let findings = self.leaks.observe(now, &leak_rows);
        if !findings.is_empty() {
            for p in &mut procs {
                p.leak = findings.get(&p.key()).copied();
            }
        }

        Snapshot {
            taken: now,
            procs,
            threads,
            handles,
            net_per_process: self.net,
            disk_per_process: disk_active,
            cpu_total: share(busy),
            mem_used: mem_total.saturating_sub(mem_avail),
            mem_total,
            devices,
            mem_committed: commit.map(|(c, l, _)| (c, l)),
            mem_cached: commit.map(|(_, _, cache)| cache),
            uptime_secs: sysproc::uptime_secs(),
            collect_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        }
    }
}

/// One line of what the widened device counters read, for a debug log: the busiest core, each adapter's rates and
/// the graphics memory in use. Built only when debug logging is on (`log::debug!` evaluates its arguments lazily).
fn device_summary(d: &pdh::DeviceLoad) -> String {
    let busiest = d.cores.iter().max_by(|a, b| a.load.total_cmp(&b.load));
    let mut s = format!("{} cores", d.cores.len());
    if let Some(c) = busiest {
        s += &format!(", busiest {},{} at {:.0} %", c.group, c.index, c.load);
    }
    for n in &d.nics {
        s += &format!("; nic {} rx {} tx {} B/s", n.name, n.rx_bps, n.tx_bps);
    }
    for m in &d.gpu_memory {
        s += &format!("; gpu {} {} B dedicated, {} B shared", m.adapter, m.dedicated, m.shared);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives the pacer on a made-up clock for `secs` seconds and counts what it published and primed.
    fn run(pacer: &mut Pacer, t0: Instant, from: u64, secs: u64, shown: bool, background: bool) -> (u32, u32) {
        let (mut published, mut primed) = (0, 0);
        let mut now = t0 + Duration::from_secs(from);
        let end = now + Duration::from_secs(secs);
        while now < end {
            match pacer.step(shown, background, now) {
                Step::Collect => {
                    published += 1;
                    pacer.collected(now);
                }
                Step::Prime => {
                    primed += 1;
                    pacer.collected(now);
                }
                Step::Wait(d) => now += d,
            }
            // a pass takes time of its own
            now += Duration::from_millis(20);
        }
        (published, primed)
    }

    #[test]
    fn the_tier_follows_the_window_and_the_need() {
        assert_eq!(Tier::choose(true, false), Tier::Visible);
        assert_eq!(Tier::choose(true, true), Tier::Visible);
        assert_eq!(Tier::choose(false, true), Tier::Hidden);
        assert_eq!(Tier::choose(false, false), Tier::Sleep);
        assert_eq!(Tier::Visible.interval(), Some(Duration::from_secs(1)));
        assert_eq!(Tier::Hidden.interval(), Some(Duration::from_secs(5)));
        assert_eq!(Tier::Sleep.interval(), None);
    }

    #[test]
    fn a_shown_window_gets_a_snapshot_about_every_second() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        let (n, primed) = run(&mut p, t0, 0, 60, true, false);
        assert!((55..=61).contains(&n), "{n} snapshots in a minute");
        assert_eq!(primed, 0);
    }

    #[test]
    fn a_hidden_window_with_a_need_is_served_every_five_seconds() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        // past the start-up grace
        run(&mut p, t0, 0, 10, false, true);
        let (n, _) = run(&mut p, t0, 10, 60, false, true);
        assert!((10..=12).contains(&n), "{n} snapshots in a minute");
    }

    #[test]
    fn a_hidden_window_with_no_need_collects_nothing_at_all() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        run(&mut p, t0, 0, 10, false, false);
        let (n, primed) = run(&mut p, t0, 10, 600, false, false);
        assert_eq!((n, primed), (0, 0), "an idle hidden window must not read the system");
    }

    #[test]
    fn the_window_coming_back_primes_the_counters_then_publishes() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        run(&mut p, t0, 0, 30, false, false);
        let (n, primed) = run(&mut p, t0, 30, 5, true, false);
        assert_eq!(primed, 1);
        assert!((3..=5).contains(&n), "{n}");
    }

    #[test]
    fn the_first_pass_is_not_held_back_and_startup_counts_as_shown() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        // no window yet, as at start: still collects at once and keeps going through the grace
        assert_eq!(p.step(false, false, t0), Step::Collect);
        p.collected(t0);
        let (n, _) = run(&mut p, t0, 1, 4, false, false);
        assert!(n >= 3, "{n}");
    }

    #[test]
    fn the_device_summary_names_what_it_read() {
        use crate::win::pdh::{CoreLoad, DeviceLoad, GpuMemory, NicLoad};
        assert_eq!(device_summary(&DeviceLoad::default()), "0 cores");
        let d = DeviceLoad {
            cores: vec![CoreLoad { group: 0, index: 0, load: 3.0 }, CoreLoad { group: 0, index: 5, load: 80.0 }],
            nics: vec![NicLoad { name: "Wi-Fi".into(), rx_bps: 10, tx_bps: 2 }],
            gpu_memory: vec![GpuMemory { adapter: "luid_a".into(), dedicated: 7, shared: 1 }],
            ..Default::default()
        };
        assert_eq!(
            device_summary(&d),
            "2 cores, busiest 0,5 at 80 %; nic Wi-Fi rx 10 tx 2 B/s; gpu luid_a 7 B dedicated, 1 B shared"
        );
    }

    #[test]
    #[ignore = "diagnostic: prints live data"]
    fn print_live_sample() {
        let mut c = Collector::new(crate::rules::channel());
        c.collect();
        std::thread::sleep(Duration::from_millis(1500));
        let s = c.collect();
        let mut by_cpu: Vec<_> = s.procs.iter().collect();
        by_cpu.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap());
        for p in by_cpu.iter().take(5) {
            println!(
                "cpu {:>6.2} mem {:>12} pid {:>6} {} exe={:?}",
                p.cpu, p.memory, p.pid, p.name, p.exe
            );
        }
        let with_exe = s.procs.iter().filter(|p| p.exe.is_some()).count();
        println!(
            "total {} with exe {} cpu_total {}",
            s.procs.len(),
            with_exe,
            s.cpu_total
        );
        for _ in 0..3 {
            std::thread::sleep(Duration::from_secs(1));
            let s = c.collect();
            let sum: f32 = s.procs.iter().filter(|p| p.pid != 0).map(|p| p.cpu).sum();
            println!("sum procs {sum:.2} total {:.2}", s.cpu_total);
        }
        for p in s
            .procs
            .iter()
            .filter(|p| p.name == "bash.exe" || p.name == "AnyDesk.exe")
            .take(3)
        {
            println!("check pid {} mem {} exe {:?}", p.pid, p.memory, p.exe);
        }
    }
}

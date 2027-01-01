//! The main window: the rail, the active page and the status bar. It owns the collector's receiving
//! end and forwards each snapshot to the pages.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

use crate::chart::flow::{ChartMode, Drawing, Flow, Frame};
use crate::chart::sparkline::PathCache;
use crate::collector;
use crate::empty::{self, Body, Facts};
use crate::history::{ChartHistory, Histories, Reading};
use crate::keys::{self, Hold, HoldPause};
use crate::look::rf_settings::ThemePref;
use crate::look::{self, Look, Sources};
use crate::motion::clock::Clock;
use crate::motion::spring::{Motion, Spring};
use crate::motion::springs;
use crate::palette::search::{Index, ProcAction, Run, ServiceAction};
use crate::palette::{Palette, PaletteEvent};
use crate::gpumem::{TileView, Usage};
use crate::perf::{self, ChartSize, PerfState};
use crate::pick::{Picked, Picker};
use crate::procs::columns::ColumnSet;
use crate::procs::model::{Sort, SortKey, ViewMode};
use crate::procs::strip::{self, Click, Hot, StripMode, StripState, Tile};
use crate::procs::view::{Efficiency, FindWindow, FreezeAll, InspectorChanged, OpenDevice, OpenLocation, ProcessesView, SearchOnline, ViewChanged};
use crate::rail::{self, RailState};
use crate::registry::{self, Command};
use crate::snapshot::Snapshot;
use crate::state::{self, Rect, SavedSort, SavedWindow, State};
use crate::statusbar::{self, StatusState};
use crate::text;

/// How quickly the strip folds and opens: a critically damped spring, in 150 ms or so.
const STRIP_SPRING: f64 = 40.0;

/// How long after the last change the window's state is written: a drag across the screen is one write.
const SAVE_DELAY: Duration = Duration::from_millis(600);

/// The pages of the main area, in rail order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Processes,
    Performance,
    Startup,
    Services,
    Connections,
    Sensors,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Processes,
        Page::Performance,
        Page::Startup,
        Page::Services,
        Page::Connections,
        Page::Sensors,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Processes => text::tab_processes(),
            Page::Performance => text::tab_performance(),
            Page::Startup => text::tab_startup(),
            Page::Services => text::tab_services(),
            Page::Connections => text::tab_connections(),
            Page::Sensors => text::tab_sensors(),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Page::Processes => "page-processes",
            Page::Performance => "page-performance",
            Page::Startup => "page-startup",
            Page::Services => "page-services",
            Page::Connections => "page-connections",
            Page::Sensors => "page-sensors",
        }
    }

    /// The rail's icon, one of gpui-kit's embedded set.
    pub fn icon(self) -> &'static str {
        match self {
            Page::Processes => "icons/activity.svg",
            Page::Performance => "icons/gauge.svg",
            Page::Startup => "icons/rocket.svg",
            Page::Services => "icons/server-cog.svg",
            Page::Connections => "icons/network.svg",
            Page::Sensors => "icons/thermometer-sun.svg",
        }
    }

    /// The name the saved state uses, which stays when the label is translated or reworded.
    pub fn key(self) -> &'static str {
        match self {
            Page::Processes => "processes",
            Page::Performance => "performance",
            Page::Startup => "startup",
            Page::Services => "services",
            Page::Connections => "connections",
            Page::Sensors => "sensors",
        }
    }

    pub fn from_key(key: &str) -> Option<Page> {
        Page::ALL.into_iter().find(|p| p.key() == key)
    }
}

/// A device with its own panel on the Performance page. Each physical disk is one, by Windows' number for it, as
/// in Task Manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    Cpu,
    Memory,
    Disk(u32),
    Network,
    Gpu,
    /// The whole machine's power (`crate::power`): a panel of the Performance page, not a device of its own.
    Power,
}

impl Device {
    /// A number of its own, for element ids.
    pub fn id(self) -> usize {
        match self {
            Device::Cpu => 0,
            Device::Memory => 1,
            Device::Network => 2,
            Device::Gpu => 3,
            Device::Power => 4,
            Device::Disk(n) => 100 + n as usize,
        }
    }

    /// The name the saved state uses for the device (its chart's size): a disk by Windows' number for it.
    pub fn key(self) -> String {
        match self {
            Device::Cpu => "cpu".into(),
            Device::Memory => "memory".into(),
            Device::Network => "network".into(),
            Device::Gpu => "gpu".into(),
            Device::Power => "power".into(),
            Device::Disk(n) => format!("disk{n}"),
        }
    }
}

/// The devices in Task Manager's order: processor, memory, each disk, network, graphics. The disks are those the
/// latest snapshot has counters for.
pub fn devices(snap: Option<&Snapshot>) -> Vec<Device> {
    let mut v = vec![Device::Cpu, Device::Memory];
    v.extend(snap.into_iter().flat_map(|s| s.devices.disks.iter().map(|d| Device::Disk(d.number))));
    v.extend([Device::Network, Device::Gpu]);
    v
}

/// A device's name on its panel: "Disk 1 (C:)" for a disk.
pub fn device_label(device: Device, snap: Option<&Snapshot>) -> String {
    match device {
        Device::Cpu => text::card_cpu().into(),
        Device::Memory => text::card_memory().into(),
        Device::Network => text::card_network().into(),
        Device::Gpu => text::card_gpu().into(),
        Device::Power => text::card_power().into(),
        Device::Disk(n) => {
            let letters = snap
                .and_then(|s| s.devices.disks.iter().find(|d| d.number == n))
                .map(|d| d.letters.clone())
                .unwrap_or_default();
            text::disk_label(n, &letters)
        }
    }
}

pub fn device_color(device: Device, m: &crate::look::palette::MetricColors) -> Hsla {
    match device {
        Device::Cpu => m.cpu,
        Device::Memory => m.memory,
        Device::Disk(_) => m.disk,
        Device::Network => m.network,
        Device::Gpu => m.gpu,
        Device::Power => m.power,
    }
}

pub struct TaskManager {
    page: Page,
    processes: Entity<ProcessesView>,
    services: Entity<crate::services::ServicesView>,
    startup: Entity<crate::startup::StartupView>,
    sensors: Entity<crate::sensors::SensorsView>,
    connections: Entity<crate::connections::ConnectionsView>,
    last: Option<Arc<Snapshot>>,
    elevated: bool,
    look: Look,
    sources: Sources,
    charts: ChartHistory,
    /// What the machine is (processor, memory, graphics, network), read once in the background.
    hardware: Option<Arc<crate::win::hwinfo::Hardware>>,
    /// Each device's minute for the charts, built when a sample comes and not again until the next: the charts are
    /// drawn up to 60 times a second. While the pages are paused it stays as it was, so the charts stand still too.
    readings: HashMap<Device, Reading>,
    /// The built paths of each device's Performance panel chart.
    panel_caches: HashMap<Device, PathCache>,
    /// The GPU panel's dedicated and shared memory charts' built paths.
    memory_caches: [PathCache; 2],
    /// The graphics memory in use in the latest snapshot, with the totals once the hardware is known: built once per
    /// sample, for the GPU panel and the strip's GPU tile.
    gpu_memory: Option<Usage>,
    /// What the GPU tile of the Now strip shows; kept between runs.
    gpu_view: TileView,
    /// Each Performance card's chart size by its device's key, as chosen by a right click; kept between runs. A card
    /// not in it is medium.
    chart_sizes: HashMap<String, ChartSize>,
    /// Where the charts' flow stands since the last sample, and how often they are drawn while it goes on.
    flow: Flow,
    chart_mode: ChartMode,
    /// How far the widest chart moves in one step, in pixels: the power-saving mode times its frames by it.
    widest_step: Rc<Cell<f32>>,
    px_per_step: f32,
    /// A timed frame is on its way; one is enough.
    flow_armed: bool,
    /// The Now strip above the Processes table: how it is shown, how high it is now (it folds and opens by a spring),
    /// each tile's built paths, and which tiles have been heavily loaded for a while.
    strip_mode: StripMode,
    strip_height: Motion,
    strip_clock: Clock,
    /// The window's own motions, on one clock: the rail's width as it opens and closes, the active page's pill
    /// sliding between the rail's entries, and a page coming in (0 just switched, 1 settled).
    ui_clock: Clock,
    /// rustyfiles' font, text size and Explorer-font switch as last put on the window: a change of them alone (the
    /// colours the same) puts them on again.
    applied_font: Option<(Option<String>, u16, bool)>,
    /// HyperGlass behind the window (rustyfiles' backdrop "glass"), as inalterm and rustyfiles run it: Mica while the
    /// engine starts, transparent with thin washes once it draws, Mica for good if it fails.
    glass: crate::glass::Glass,
    glass_shown: bool,
    /// What the glass was last set up for (wanted, the material under it), and the look last handed to the engine.
    glass_key: Option<(bool, WindowBackgroundAppearance)>,
    glass_look: Option<([u8; 5], bool)>,
    rail_width: Motion,
    rail_pill: Motion,
    rail_turn: Motion,
    page_in: Motion,
    strip_caches: HashMap<Tile, PathCache>,
    hot: [Hot; 5],
    /// The Performance panel shown open (full width, with details).
    expanded: Option<Device>,
    /// The opened panel's hour, built with the readings once per sample.
    hour: Option<perf::Hour>,
    /// The CPU grid steps with the samples, never with the flowing chart's animation clock (66).
    logical_processors: bool,
    core_charts: Vec<crate::history::CoreChart>,
    perf_focus: FocusHandle,
    /// "Freeze all" is on: the pause is the user's, and only pressing it again ends it.
    frozen: bool,
    /// The rail shows icons only, by the user's choice.
    rail_collapsed: bool,
    skip_end_confirm: bool,
    record_while_closed: bool,
    search: crate::search::Settings,
    /// One focus target per rail entry, in `Page::ALL` order.
    rail_focus: Vec<FocusHandle>,
    /// Holding Ctrl pauses the pages.
    hold: HoldPause,
    /// What is kept for the next start: the window as last seen, and the Processes view as last announced.
    window_state: Option<SavedWindow>,
    view: (ViewMode, Sort),
    /// The Processes table's columns, as last announced.
    columns: ColumnSet,
    /// The inspector drawer as last announced: open, and its width.
    inspector: (bool, f32),
    /// A write of the state is waiting out `SAVE_DELAY`.
    save_armed: bool,
    /// The command palette while it is up (it stays a moment after it is dismissed, fading out), and whether it
    /// chose something: then the chosen action decides where the keyboard goes.
    palette: Option<Entity<Palette>>,
    palette_ran: bool,
    palette_sub: Option<Subscription>,
    /// The user is pointing at a window to find its process. Dropping it takes its windows off the screen.
    picking: Option<(Entity<Picker>, Subscription)>,
    /// When the window was made: the first snapshot is waited for from then.
    born: Instant,
    /// A redraw for the skeleton's or the stall's moment is waiting on a timer.
    wait_armed: bool,
    _subs: Vec<Subscription>,
    // Closing the window must drop both receivers even if the workers have nothing new to send (48).
    _look_task: Task<()>,
    _snapshot_task: Task<()>,
    /// HyperTask's Start menu shortcut and its key (issue 1); `None` until it has been read.
    shortcut: Option<crate::win::shortcut::State>,
    /// Only the latest background read may update the Task Manager menu (40).
    replacement: Option<crate::win::replace::Replacement>,
    replacement_read: Option<Task<()>>,
    changing_replacement: bool,
}

impl TaskManager {
    pub fn new(theme_arg: Option<ThemePref>, saved: State, histories: Histories, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // the look first: the components created below read gpui-kit's theme. Until the watcher has read rustyfiles'
        // settings, the theme rustyfiles passed is used, so the first frame is already in the right colours.
        let mut sources = Sources::default();
        sources.rf.theme = theme_arg.unwrap_or_default();
        let look = look::resolve(&sources, look::is_dark(window.appearance()));
        look::apply(&look, &sources.rf, window, cx);

        let mut look_sources = look::watch::watch(theme_arg);
        let look_task = cx.spawn_in(window, async move |this, cx| {
            while let Some(sources) = look_sources.next().await {
                let alive = this.update_in(cx, |this, window, cx| {
                    rf_ui::wheel_pan::ON.store(sources.rf.middle_drag_scroll, std::sync::atomic::Ordering::Relaxed);
                    this.sources = sources;
                    this.refresh_look(window, cx);
                    // (not only for a new look: the wheel's setting changes what the window listens to)
                    cx.notify();
                });
                if alive.is_err() {
                    break; // dropping the receiver stops the watcher
                }
            }
        });
        cx.observe_window_appearance(window, |this, window, cx| this.refresh_look(window, cx))
            .detach();

        let page = saved.page.as_deref().and_then(Page::from_key).unwrap_or(Page::Processes);
        let view = (
            saved.view_mode.as_deref().and_then(ViewMode::from_key).unwrap_or(ViewMode::Types),
            saved
                .sort
                .as_ref()
                .and_then(|s| SortKey::from_key(&s.key).map(|key| Sort { key, desc: s.desc }))
                .unwrap_or_default(),
        );
        let elevated = crate::win::shell::is_elevated();
        let inspector = (saved.inspector_open, saved.inspector_width.unwrap_or(crate::inspector::DEFAULT_WIDTH));
        let mut columns = ColumnSet::from_keys(saved.columns.iter().flatten().map(String::as_str));
        columns.restore_widths(&saved.column_widths);
        let processes = cx.new(|cx| ProcessesView::new(elevated, view, columns.clone(), inspector, window, cx));
        processes.update(cx, |p, cx| {
            p.set_skip_end_confirm(saved.skip_end_confirm);
            p.set_look(&look, cx);
        });
        let services = cx.new(|cx| crate::services::ServicesView::new(elevated, window, cx));
        services.update(cx, |s, cx| s.set_look(&look, cx));
        services.update(cx, |s, cx| s.set_shown(page == Page::Services, cx));
        let startup = cx.new(|cx| crate::startup::StartupView::new(window, cx));
        startup.update(cx, |s, cx| s.set_look(&look, cx));
        startup.update(cx, |s, cx| s.set_shown(page == Page::Startup, cx));
        let connections = cx.new(|cx| crate::connections::ConnectionsView::new(window, cx));
        connections.update(cx, |s, cx| s.set_look(&look, cx));
        connections.update(cx, |s, cx| s.set_shown(page == Page::Connections, cx));
        let sensors = cx.new(crate::sensors::SensorsView::new);
        sensors.update(cx, |s, cx| s.set_look(&look, cx));
        sensors.update(cx, |s, cx| s.set_shown(page == Page::Sensors, cx));

        // the firmware table and the graphics adapters take a moment to read: never on the UI thread
        // the Start menu shortcut: pointed at this copy when an update moved the add-on, then read for the sidebar
        let shortcut = crate::blocking::run("hypertask-shortcut", || {
            if let Err(e) = crate::win::shortcut::repair() {
                log::warn!("could not repair the Start menu shortcut: {e:#}");
            }
            crate::win::shortcut::state()
        });
        cx.spawn(async move |this, cx| match shortcut.await {
            Some(Ok(state)) => {
                let _ = this.update(cx, |this, cx| this.set_shortcut(state, cx));
            }
            Some(Err(e)) => log::warn!("could not read the Start menu shortcut: {e:#}"),
            None => {}
        })
        .detach();

        let hardware = crate::blocking::run("hypertask-hardware", crate::win::hwinfo::read);
        cx.spawn(async move |this, cx| {
            if let Some(hw) = hardware.await {
                let (p, e, lp) = crate::win::hwinfo::class_counts(&hw.cpu.core_classes);
                log::debug!("processor cores: {p} performance, {e} efficiency, {lp} low-power");
                let _ = this.update(cx, |this, cx| {
                    let hw = Arc::new(hw);
                    this.processes.update(cx, |p, cx| p.set_hardware(hw.clone(), cx));
                    this.hardware = Some(hw);
                    // the totals of the graphics memory come with it
                    this.refresh_gpu_memory();
                    cx.notify();
                });
            }
        })
        .detach();

        // the power history of earlier runs: read in the background, merged with what this run records meanwhile
        if let Some(path) = crate::power::log::path() {
            let minute = (unix_now() / 60) as u32;
            let job = crate::blocking::run("hypertask-power-load", move || crate::power::log::load(&path, minute));
            cx.spawn(async move |this, cx| {
                if let Some(minutes) = job.await {
                    let _ = this.update(cx, |this, cx| {
                        log::debug!("power history: {} minutes read", minutes.len());
                        let ready = this.charts.recording().power.loaded(minutes, unix_now());
                        this.write_power(ready);
                        cx.notify();
                    });
                }
            })
            .detach();
        }

        let mut snapshots = collector::spawn();
        let mut resuming = histories.cpu.last().is_some();
        let snapshot_task = cx.spawn_in(window, async move |this, cx| {
            while let Some(snap) = snapshots.next().await {
                let alive = this.update(cx, |this, cx| {
                    let data = this.charts.recording();
                    // The first pass primes the rate counters. Keep the recorded samples until rates are ready (48).
                    if !resuming {
                        data.histories.push(&snap);
                    }
                    resuming = false;
                    // the power history records on, paused or not, as the other histories do
                    let ready = data.power.sample(&snap, this.hardware.as_deref(), Instant::now(), unix_now());
                    this.write_power(ready);
                    this.ask_usb(cx);
                    if this.charts.paused() {
                        return;
                    }
                    this.processes.update(cx, |p, cx| p.apply(snap.clone(), cx));
                    this.last = Some(snap);
                    this.flow.arrive(Instant::now());
                    this.rebuild_readings();
                    this.update_hot(Instant::now());
                    cx.notify();
                });
                if alive.is_err() {
                    break; // dropping the receiver stops the collector
                }
                // The charts flow on their own clock (`chart::flow`): `render` asks for the frames it needs, so
                // there is no timer here.
            }
        });

        // A stalled collector sends nothing, so nothing would redraw: tick once a second, but redraw only while the
        // data is stale (the warning counts the seconds). Fresh data redraws on its own when a snapshot arrives.
        cx.spawn(async move |this, cx| {
            // seconds left after a sleep ended: the first fresh snapshot is a pass or two away, and the warning
            // would flash on a window that was just brought back
            let mut grace = 0u8;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                // a sleeping collector (window hidden, nothing wants numbers) sends nothing on purpose
                if collector::asleep() {
                    grace = 3;
                } else {
                    grace = grace.saturating_sub(1);
                }
                let quiet = grace > 0;
                let alive = this.update(cx, |this, cx| {
                    // a paused window holds its last snapshot on purpose: that is not a stall
                    if !quiet
                        && !this.charts.paused()
                        && this
                            .last
                            .as_ref()
                            .is_some_and(|s| statusbar::is_stale(s.taken.elapsed()))
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let subs = vec![
            // The pages know what to search for. The window keeps the user's choice of site (69).
            cx.subscribe(&processes, |this, _, ev: &crate::search::Requested, _| this.search.open(&ev.0)),
            cx.subscribe(&services, |this, _, ev: &crate::search::Requested, _| this.search.open(&ev.0)),
            cx.subscribe(&startup, |this, _, ev: &crate::search::Requested, _| this.search.open(&ev.0)),
            // the Processes view's mode, sort or columns changed
            cx.subscribe(&processes, |this, _, ev: &ViewChanged, cx| {
                this.view = (ev.mode, ev.sort);
                this.columns = ev.columns.clone();
                this.schedule_save(cx);
            }),
            // the inspector was opened, closed or widened
            cx.subscribe(&processes, |this, _, ev: &InspectorChanged, cx| {
                this.inspector = (ev.open, ev.width);
                this.schedule_save(cx);
            }),
            // the Processes toolbar's "Freeze all"
            cx.subscribe(&processes, |this, _, ev: &FreezeAll, cx| this.set_frozen(ev.0, cx)),
            // the Processes toolbar's crosshair
            cx.subscribe_in(&processes, window, |this, _, _: &FindWindow, window, cx| this.find_window(window, cx)),
            // a device on the inspector's "This PC" card
            cx.subscribe_in(&processes, window, |this, _, ev: &OpenDevice, window, cx| {
                this.open_device(ev.0, window, cx);
            }),
            // moved or resized: the new place is kept, and the rail may change shape
            cx.observe_window_bounds(window, |this, window, cx| {
                this.window_state = Some(window_state(window));
                this.schedule_save(cx);
                cx.notify();
            }),
            // Ctrl released in another window is never seen here: the hold ends with the keyboard
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh_replacement(cx);
                } else if this.hold.lost_focus() && !this.frozen {
                    this.set_paused(false, cx);
                }
            }),
            // a key pressed while Ctrl is down makes it a shortcut, not a hold
            cx.observe_keystrokes(|this, _, _, _| this.hold.key_pressed()),
            // the last word on the way out: what the debounce hadn't written yet
            cx.on_release(|this, _| {
                let state_job = state::path().map(|path| (path, this.current_state()));
                // the minute being recorded, so the next start's hour and day include it
                let power_job = crate::power::log::path().map(|path| (path, this.charts.recording().power.tail())).filter(|(_, m)| !m.is_empty());
                if state_job.is_some() || power_job.is_some() {
                    // the writes run on their own thread and the exit waits only a moment for them: a slow or
                    // network profile folder must not hold the window's closing
                    let (done, wait) = std::sync::mpsc::channel();
                    let started = std::thread::Builder::new().name("hypertask-state-exit".into()).spawn(move || {
                        if let Some((path, state)) = state_job {
                            let _ = state::save(&state, &path);
                        }
                        if let Some((path, minutes)) = power_job {
                            let _ = crate::power::log::append(&path, &minutes);
                        }
                        let _ = done.send(());
                    });
                    if started.is_ok() {
                        let _ = wait.recv_timeout(Duration::from_millis(400));
                    }
                }
            }),
        ];

        // Settings will choose; until it exists the environment can, to try a mode
        let strip_mode = std::env::var("HYPERTASK_NOW_STRIP").ok().and_then(|v| StripMode::from_name(&v)).unwrap_or_default();
        let mut this = Self {
            page,
            processes,
            services,
            startup,
            sensors,
            connections,
            last: None,
            elevated,
            look,
            sources,
            charts: ChartHistory::default(),
            hardware: None,
            readings: HashMap::new(),
            panel_caches: HashMap::new(),
            memory_caches: Default::default(),
            gpu_memory: None,
            gpu_view: saved.gpu_tile_view.as_deref().and_then(TileView::from_key).unwrap_or_default(),
            chart_sizes: saved
                .chart_sizes
                .iter()
                .flatten()
                .filter_map(|(card, size)| Some((card.clone(), ChartSize::from_key(size)?)))
                .collect(),
            flow: Flow::default(),
            // Settings > Refresh and Animations will choose; until it exists the environment can, to try a mode
            chart_mode: std::env::var("HYPERTASK_CHART_MODE")
                .ok()
                .and_then(|v| ChartMode::from_name(&v))
                .unwrap_or(ChartMode::Balanced),
            widest_step: Rc::default(),
            px_per_step: 3.0,
            flow_armed: false,
            strip_mode,
            strip_height: Motion::at(Spring::critical(STRIP_SPRING), strip::wanted_height(strip_mode, f32::from(window.viewport_size().height))),
            strip_clock: Clock::new(),
            ui_clock: Clock::new(),
            applied_font: None,
            glass: crate::glass::Glass::default(),
            glass_shown: false,
            glass_key: None,
            glass_look: None,
            rail_width: Motion::at(springs::SMOOTH, if saved.rail_collapsed { rail::COLLAPSED } else { rail::EXPANDED }),
            rail_pill: Motion::at(springs::SNAPPY, rail::pill_top(page_index(page))),
            rail_turn: Motion::at(springs::BOUNCY, if saved.rail_collapsed { 1. } else { 0. }),
            page_in: Motion::at(springs::LIVELY, 1.),
            strip_caches: Tile::ALL.iter().map(|t| (*t, PathCache::default())).collect(),
            hot: Default::default(),
            expanded: None,
            hour: None,
            logical_processors: saved.logical_processors,
            core_charts: Vec::new(),
            perf_focus: cx.focus_handle(),
            frozen: false,
            rail_collapsed: saved.rail_collapsed,
            skip_end_confirm: saved.skip_end_confirm,
            record_while_closed: saved.record_while_closed,
            search: saved.search,
            rail_focus: Page::ALL.iter().map(|_| cx.focus_handle().tab_stop(true)).collect(),
            hold: HoldPause::default(),
            window_state: Some(window_state(window)),
            view,
            columns,
            inspector,
            save_armed: false,
            palette: None,
            palette_ran: false,
            palette_sub: None,
            picking: None,
            born: Instant::now(),
            wait_armed: false,
            shortcut: None,
            replacement: None,
            replacement_read: None,
            changing_replacement: false,
            _subs: subs,
            _look_task: look_task,
            _snapshot_task: snapshot_task,
        };
        this.refresh_replacement(cx);
        // On reopening, show the measurements taken while the window was closed (48).
        this.charts.shown.histories = histories;
        this.rebuild_readings();
        // so the keys of the page act from the first moment
        this.focus_page(window, cx);
        this
    }

    /// Freezes the pages on their last snapshot, or lets them follow again. The next snapshot after a resume is at
    /// most a second away.
    /// "Freeze all" (the Processes toolbar, the palette): the numbers and the rows stand still until it is pressed again;
    /// unlike holding Ctrl, letting a key go or leaving the window does not end it.
    pub fn set_frozen(&mut self, frozen: bool, cx: &mut Context<Self>) {
        self.frozen = frozen;
        self.processes.update(cx, |p, cx| p.set_frozen_all(frozen, cx));
        self.set_paused(frozen, cx);
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if self.charts.paused() != paused {
            self.charts.set_paused(paused);
            if paused {
                // the charts stop where they are; what comes meanwhile is kept in the histories only
                self.flow.freeze(Instant::now());
                // The grid can be opened during a hold. Keep the same minute even if it was closed (66).
                if self.core_charts.is_empty() {
                    self.core_charts = self.charts.shown.histories.core_charts();
                }
            } else {
                self.flow.restart(Instant::now());
                self.rebuild_readings();
            }
            cx.notify();
        }
    }

    /// Ctrl went down or up. A Ctrl held for a moment pauses the pages; a quick one is a shortcut and does not.
    fn ctrl_changed(&mut self, down: bool, cx: &mut Context<Self>) {
        match self.hold.ctrl_changed(down, Instant::now()) {
            Hold::Idle => {}
            Hold::Wait => {
                cx.spawn(async move |this, cx| {
                    // a little over the hold time, so a timer that wakes early doesn't miss it
                    cx.background_executor().timer(keys::HOLD + Duration::from_millis(10)).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.hold.due(Instant::now()) {
                            this.set_paused(true, cx);
                        }
                    });
                })
                .detach();
            }
            // letting Ctrl go ends a hold, never a "Freeze all"
            Hold::Resume if !self.frozen => self.set_paused(false, cx),
            Hold::Resume => {}
        }
    }

    fn refresh_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let base = look::resolve(&self.sources, look::is_dark(window.appearance()));
        let black = self.sources.rf.theme == ThemePref::Black;
        let next = if self.glass_shown && base.glass { look::over_glass(base, self.sources.rf.hg[4], black) } else { base };
        let font = (self.sources.rf.font.clone(), self.sources.rf.text_percent, self.sources.rf.explorer_font);
        if next != self.look || self.applied_font.as_ref() != Some(&font) {
            self.look = next;
            self.applied_font = Some(font);
            look::apply(&next, &self.sources.rf, window, cx);
            self.processes.update(cx, |p, cx| p.set_look(&next, cx));
            self.services.update(cx, |s, cx| s.set_look(&next, cx));
            self.startup.update(cx, |s, cx| s.set_look(&next, cx));
            self.sensors.update(cx, |s, cx| s.set_look(&next, cx));
            self.connections.update(cx, |s, cx| s.set_look(&next, cx));
            cx.notify();
        }
        self.sync_glass(base, window, cx);
    }

    /// Starts or stops HyperGlass as rustyfiles' backdrop asks, and hands the engine rustyfiles' HyperGlass look.
    fn sync_glass(&mut self, base: Look, window: &mut Window, cx: &mut Context<Self>) {
        use crate::glass::Glass;
        let want = base.glass && Glass::AVAILABLE;
        let look_now = (self.sources.rf.hg, self.sources.rf.hg_freeze_behind);
        if want && self.glass_look != Some(look_now) {
            // the glass looks as it does in rustyfiles (its Settings › HyperGlass), the same values
            self.glass_look = Some(look_now);
            Glass::set_look(look_now.0, look_now.1);
        }
        let key = (want, base.material);
        if self.glass_key != Some(key) {
            if self.glass_key.is_some_and(|(g, _)| g != want) {
                // the user chose again: an earlier failure is old news
                self.glass.clear_failure();
            }
            self.glass_key = Some(key);
            if self.glass.is_on() {
                self.glass.stop();
                self.set_glass_shown(false, window, cx);
            }
            if want && self.glass.failure().is_none() {
                self.start_glass(base.palette.dark, window, cx);
            }
        }
        self.glass.set_dark(base.palette.dark);
    }

    fn set_glass_shown(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.glass_shown == shown {
            return;
        }
        self.glass_shown = shown;
        if !shown {
            // "Transparent" turns on an accent policy the Mica calls don't turn off: clear it first
            window.set_background_appearance(WindowBackgroundAppearance::Opaque);
        }
        // the washes and the material change with it
        self.applied_font = None;
        self.refresh_look(window, cx);
    }

    fn start_glass(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::glass::Poll;
        if !self.glass.start(hwnd_of(window), dark) {
            log::warn!("HyperGlass did not start: {}", self.glass.failure().unwrap_or_default());
            return;
        }
        // The engine reports from its own thread: ask every 50 ms until it has drawn, then every 500 ms so a glass
        // lost later (a removed graphics device) is noticed quickly.
        let generation = self.glass.generation();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(shown) = this.update(cx, |t, _| t.glass.shown()) else { break };
                let ms = if shown { 500 } else { 50 };
                cx.background_executor().timer(Duration::from_millis(ms)).await;
                let Ok(go_on) = this.update_in(cx, |t, window, cx| match t.glass.poll(generation) {
                    Poll::Stop => false,
                    Poll::Starting => true,
                    Poll::Running { first } => {
                        if first {
                            t.set_glass_shown(true, window, cx);
                        }
                        true
                    }
                    Poll::Failed => {
                        t.set_glass_shown(false, window, cx);
                        false
                    }
                }) else {
                    break;
                };
                if !go_on {
                    break;
                }
            }
        })
        .detach();
    }

    /// Shows a page and gives it the keyboard, so its own keys (Delete, Esc, the arrows) act from the first press.
    pub fn open(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // a page chosen by key or click while the palette is up dismisses it; the page takes the keyboard
        if let Some(palette) = self.palette.clone() {
            self.palette_ran = true;
            palette.update(cx, |p, cx| p.close(cx));
        }
        if self.page != page {
            // the new page comes in from a little below, fading up; the old one is simply gone
            self.page_in = Motion::at(springs::LIVELY, 0.);
            self.page_in.set_target(1., self.ui_clock.now(), self.motion(cx));
        }
        self.page = page;
        self.refresh_core_charts();
        self.services.update(cx, |s, cx| s.set_shown(page == Page::Services, cx));
        self.startup.update(cx, |s, cx| s.set_shown(page == Page::Startup, cx));
        self.sensors.update(cx, |s, cx| s.set_shown(page == Page::Sensors, cx));
        self.connections.update(cx, |s, cx| s.set_shown(page == Page::Connections, cx));
        self.focus_page(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Processes => self.processes.update(cx, |p, cx| p.focus_table(window, cx)),
            Page::Services => self.services.update(cx, |s, cx| s.focus_table(window, cx)),
            // Esc closes the open panel: the page needs the keyboard focus for that
            Page::Performance => window.focus(&self.perf_focus, cx),
            Page::Sensors => {}
            Page::Connections => self.connections.update(cx, |s, cx| s.focus_table(window, cx)),
            Page::Startup => self.startup.update(cx, |s, cx| s.focus_table(window, cx)),
        }
    }

    /// Ctrl+F and "/": the search box of the page, where it has one.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Processes => self.processes.update(cx, |p, cx| p.focus_search(window, cx)),
            Page::Services => self.services.update(cx, |s, cx| s.focus_search(window, cx)),
            Page::Startup => self.startup.update(cx, |s, cx| s.focus_search(window, cx)),
            Page::Performance | Page::Sensors => {}
            Page::Connections => self.connections.update(cx, |s, cx| s.focus_search(window, cx)),
        }
    }

    /// Ctrl+1..9: the page the digit names, if there is one yet.
    fn go_digit(&mut self, digit: u8, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = keys::page_for_digit(digit) {
            self.open(page, window, cx);
        }
    }

    /// What the commands depend on, as the window is now.
    fn command_context(&self) -> registry::Context {
        registry::Context {
            page: self.page,
            paused: self.charts.paused(),
            rail_collapsed: self.rail_collapsed,
            details_open: self.inspector.0,
            elevated: self.elevated,
        }
    }

    /// Ctrl+K: opens the command palette, or dismisses it when it is up. It searches what is in memory (the
    /// commands, the latest snapshot, the services read last), so it opens at once.
    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.palette.clone() {
            palette.update(cx, |p, cx| p.close(cx));
            return;
        }
        let ctx = self.command_context();
        let commands: Vec<_> =
            registry::all().into_iter().filter(|c| c.available(&ctx)).map(|c| (c, c.title(&ctx), c.shortcut())).collect();
        let services = self.services.read(cx).palette_list(cx);
        let index = Index::build(&commands, self.last.as_deref(), &services);
        let (look, animate) = (self.look, self.motion(cx));
        let palette = cx.new(|cx| Palette::new(index, look, animate, window, cx));
        self.palette_ran = false;
        self.palette_sub = Some(cx.subscribe_in(&palette, window, |this, _, ev: &PaletteEvent, window, cx| match ev {
            PaletteEvent::Run(run) => {
                this.palette_ran = true;
                // the keyboard goes back to the page first; the action may then take it somewhere else
                this.focus_page(window, cx);
                this.run(run.clone(), window, cx);
            }
            PaletteEvent::Gone => {
                this.palette = None;
                this.palette_sub = None;
                if !this.palette_ran {
                    this.focus_page(window, cx);
                }
                cx.notify();
            }
        }));
        self.palette = Some(palette);
        cx.notify();
    }

    /// Carries out what the palette chose, with the same actions the keys and buttons use.
    fn run(&mut self, run: Run, window: &mut Window, cx: &mut Context<Self>) {
        match run {
            Run::Command(c) => self.run_command(c, window, cx),
            Run::Process(key, action) => {
                self.open(Page::Processes, window, cx);
                // a result for a process that ended since (or whose PID is another process now) finds nothing
                if !self.processes.update(cx, |p, cx| p.reveal_process(key, window, cx)) {
                    let msg = text::already_ended(&text::pid_label(key.pid));
                    window.push_notification(Notification::info(msg), cx);
                    return;
                }
                self.processes.update(cx, |p, cx| match action {
                    ProcAction::Show => {}
                    ProcAction::End => p.confirm_end(false, window, cx),
                    ProcAction::EndTree => p.confirm_end(true, window, cx),
                    ProcAction::OpenLocation => p.open_location(&OpenLocation, window, cx),
                    ProcAction::Efficiency => p.efficiency(&Efficiency, window, cx),
                    ProcAction::SearchOnline => p.search_online(&SearchOnline, window, cx),
                });
            }
            Run::Service(name, action) => {
                self.open(Page::Services, window, cx);
                if !self.services.update(cx, |s, cx| s.reveal(&name, window, cx)) {
                    window.push_notification(Notification::info(text::gone_from_list(&name)), cx);
                    return;
                }
                let act = match action {
                    ServiceAction::Show => return,
                    ServiceAction::Start => crate::win::services::Action::Start,
                    ServiceAction::Stop => crate::win::services::Action::Stop,
                    ServiceAction::Restart => crate::win::services::Action::Restart,
                };
                self.services.update(cx, |s, cx| s.run(act, window, cx));
            }
        }
    }

    fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Page(page) => self.open(page, window, cx),
            Command::TogglePause => {
                let frozen = !self.frozen;
                self.set_frozen(frozen, cx);
            }
            Command::ToggleRail => self.toggle_rail(cx),
            Command::ToggleDetails => {
                let open = !self.inspector.0;
                self.processes.update(cx, |p, cx| p.set_inspector(open, window, cx));
            }
            Command::FocusSearch => self.focus_search(window, cx),
            Command::FindWindow => self.find_window(window, cx),
            Command::RunAsAdmin => self.relaunch_elevated(window, cx),
            Command::OpenServicesConsole => {
                drop(crate::blocking::run("hypertask-services-msc", crate::win::shell::open_services_console));
            }
        }
    }

    /// "Find a window's process": the user points at a window on the screen (`crate::pick`), and its process is shown in
    /// the list.
    fn find_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking.is_some() {
            return;
        }
        let (owner, main, look) = (cx.entity().downgrade(), hwnd_of(window), self.look);
        let picker = cx.new(|cx| Picker::new(owner, main, look, cx));
        let sub = cx.subscribe_in(&picker, window, |this, picker, picked: &Picked, window, cx| {
            // this window first, the picker's after it: the other way round Windows gives the keyboard to another
            // program in between
            picker.update(cx, |p, _| p.uncover());
            if !matches!(picked, Picked::Left) {
                window.activate_window();
            }
            let done = this.picking.take();
            cx.spawn(async move |_, cx| cx.update(|_| drop(done))).detach();
            if let Picked::Process(pid) = picked {
                this.show_owner(*pid, window, cx);
            }
        });
        self.picking = Some((picker, sub));
    }

    /// Selects the process of the window that was clicked. A program that has only just started is in the list within
    /// two seconds, so it is looked for a little longer before it is said to have ended.
    fn show_owner(&mut self, pid: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.open(Page::Processes, window, cx);
        if self.processes.update(cx, |p, cx| p.reveal_window_owner(pid, window, cx)) {
            return;
        }
        if self.frozen {
            // the list stands still: it would never have it
            self.set_frozen(false, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            for last in [false, false, false, false, false, true] {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let shown = this.update_in(cx, |this, window, cx| {
                    let shown = this.processes.update(cx, |p, cx| p.reveal_window_owner(pid, window, cx));
                    if last && !shown {
                        window.push_notification(Notification::info(text::already_ended(&text::pid_label(pid))), cx);
                    }
                    shown
                });
                if shown.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The snapshot on screen, for the picker's badge.
    pub fn latest(&self) -> Option<Arc<Snapshot>> {
        self.last.clone()
    }

    pub fn program_icon(&self, exe: &Arc<std::path::PathBuf>, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        self.processes.update(cx, |p, cx| p.program_icon(exe, cx))
    }

    pub fn toggle_rail(&mut self, cx: &mut Context<Self>) {
        self.rail_collapsed = !self.rail_collapsed;
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn set_search(&mut self, search: crate::search::Settings, cx: &mut Context<Self>) {
        self.search = search;
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn toggle_skip_end_confirm(&mut self, cx: &mut Context<Self>) {
        self.skip_end_confirm = !self.skip_end_confirm;
        let skip = self.skip_end_confirm;
        self.processes.update(cx, |p, _| p.set_skip_end_confirm(skip));
        self.schedule_save(cx);
        cx.notify();
    }

    /// Keep only the usage data and settings. During a pause the recording is newer than the frozen charts (48).
    pub fn take_recording(&mut self) -> Option<(State, Histories)> {
        if !self.record_while_closed {
            return None;
        }
        let histories = std::mem::take(&mut self.charts.recording().histories);
        Some((self.current_state(), histories))
    }

    /// What is kept for the next start.
    fn current_state(&self) -> State {
        State {
            window: self.window_state,
            page: Some(self.page.key().into()),
            rail_collapsed: self.rail_collapsed,
            view_mode: Some(self.view.0.key().into()),
            sort: Some(SavedSort { key: self.view.1.key.key().into(), desc: self.view.1.desc }),
            inspector_open: self.inspector.0,
            inspector_width: Some(self.inspector.1),
            columns: Some(self.columns.keys().into_iter().map(String::from).collect()),
            column_widths: self.columns.saved_widths(),
            skip_end_confirm: self.skip_end_confirm,
            record_while_closed: self.record_while_closed,
            search: self.search.clone(),
            gpu_tile_view: Some(self.gpu_view.key().into()),
            logical_processors: self.logical_processors,
            // only the cards whose size was chosen: a new card, or one never touched, stays medium
            chart_sizes: Some(
                self.chart_sizes
                    .iter()
                    .filter(|(_, s)| **s != ChartSize::Medium)
                    .map(|(card, s)| (card.clone(), s.key().to_string()))
                    .collect(),
            )
            .filter(|m: &std::collections::BTreeMap<String, String>| !m.is_empty()),
        }
    }

    /// Writes the state a moment after the last change, on a thread of its own: a drag across the screen, or a run
    /// of page switches, is one write, and the interface never waits for the disk.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.save_armed {
            return;
        }
        self.save_armed = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, _| {
                this.save_armed = false;
                let Some(path) = state::path() else { return };
                let state = this.current_state();
                drop(crate::blocking::run("hypertask-state", move || {
                    if let Err(e) = state::save(&state, &path) {
                        log::warn!("saving the window state failed: {e}");
                    }
                }));
            });
        })
        .detach();
    }

    /// A click on a tile of the Now strip: the table is sorted by its column, or, when it already is, the device opens
    /// on the Performance page.
    pub fn tile_clicked(&mut self, tile: Tile, window: &mut Window, cx: &mut Context<Self>) {
        match strip::click(self.view.1, tile) {
            Click::Sort(sort) => self.processes.update(cx, |p, cx| p.set_sort(sort, cx)),
            Click::Open => self.open_device(tile.device(self.last.as_deref()), window, cx),
        }
    }

    /// A click on the GPU tile's lower half: the next view, kept for the next start.
    pub fn cycle_gpu_view(&mut self, cx: &mut Context<Self>) {
        self.set_gpu_view(self.gpu_view.next(), cx);
    }

    pub fn set_gpu_view(&mut self, view: TileView, cx: &mut Context<Self>) {
        if self.gpu_view != view {
            self.gpu_view = view;
            self.schedule_save(cx);
        }
        cx.notify();
    }

    pub fn set_cpu_graph(&mut self, logical: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.logical_processors != logical {
            self.logical_processors = logical;
            self.schedule_save(cx);
        }
        // Choosing a graph on the closed card opens it so the result is visible straight away (66).
        if self.expanded != Some(Device::Cpu) {
            self.toggle_panel(Device::Cpu, window, cx);
        } else {
            self.refresh_core_charts();
            cx.notify();
        }
    }

    fn refresh_core_charts(&mut self) {
        if self.charts.paused() {
            return;
        }
        if self.page == Page::Performance && self.expanded == Some(Device::Cpu) && self.logical_processors {
            self.core_charts = self.charts.shown.histories.core_charts();
        } else {
            self.core_charts.clear();
        }
    }

    /// A card's chart size, chosen from its right-click menu; kept for the next start.
    pub fn set_chart_size(&mut self, device: Device, size: ChartSize, cx: &mut Context<Self>) {
        if self.chart_sizes.get(&device.key()).copied().unwrap_or_default() != size {
            self.chart_sizes.insert(device.key(), size);
            self.schedule_save(cx);
        }
        cx.notify();
    }

    /// Finished minutes of the power history, appended to its file in the background.
    fn write_power(&self, minutes: Vec<crate::power::log::Minute>) {
        if minutes.is_empty() {
            return;
        }
        let Some(path) = crate::power::log::path() else { return };
        drop(crate::blocking::run("hypertask-power-write", move || {
            if let Err(e) = crate::power::log::append(&path, &minutes) {
                log::warn!("saving the power history failed: {e}");
            }
        }));
    }

    /// Reads what the USB devices declare they may draw, in the background, once the hardware is known and then
    /// every ten minutes.
    fn ask_usb(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.hardware.is_none() || !self.charts.recording().power.usb_due(now) {
            return;
        }
        self.charts.recording().power.usb_asked(now);
        let job = crate::blocking::run("hypertask-usb", || {
            let started = Instant::now();
            let u = crate::win::usb::read();
            log::debug!("usb: {} awake devices declare {:.1} W, {} asleep, read in {:?}", u.devices, u.declared_w, u.asleep, started.elapsed());
            u
        });
        cx.spawn(async move |this, cx| {
            if let Some(u) = job.await {
                let _ = this.update(cx, |this, _| this.charts.recording().power.usb = Some(u));
            }
        })
        .detach();
    }

    /// The Performance page with the device's panel open.
    pub fn open_device(&mut self, device: Device, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = Some(device);
        self.hour = perf::Hour::of(&self.charts.shown.histories, device, self.gpu_memory.as_ref());
        self.charts.shown.power.rebuild(device == Device::Power);
        self.open(Page::Performance, window, cx);
    }

    /// Tells each tile of the strip how loaded its device is, for the amber a long heavy load earns.
    fn update_hot(&mut self, now: Instant) {
        let h = &self.charts.shown.histories;
        let disk = match Tile::Disk.device(self.last.as_deref()) {
            Device::Disk(n) => h.disks.get(&n).and_then(|d| d.last()),
            _ => None,
        };
        for (tile, value) in [(Tile::Cpu, h.cpu.last()), (Tile::Memory, h.mem.last()), (Tile::Disk, disk), (Tile::Gpu, h.gpu.last())] {
            self.hot[tile.index()].update(value, now);
        }
    }

    pub fn toggle_panel(&mut self, device: Device, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = (self.expanded != Some(device)).then_some(device);
        self.refresh_core_charts();
        self.hour = self.expanded.and_then(|d| perf::Hour::of(&self.charts.shown.histories, d, self.gpu_memory.as_ref()));
        self.charts.shown.power.rebuild(self.expanded == Some(Device::Power));
        // Esc closes the open panel: the page needs the keyboard focus for that
        window.focus(&self.perf_focus, cx);
        cx.notify();
    }

    pub fn collapse_panel(&mut self, cx: &mut Context<Self>) {
        self.expanded = None;
        self.refresh_core_charts();
        self.hour = None;
        self.charts.shown.power.rebuild(false);
        cx.notify();
    }

    /// How the wait for the first snapshot looks now, for the pages that draw charts: nothing for a moment, then a
    /// skeleton, then, after ten seconds, an admission that nothing has come. One redraw is asked for at each of the
    /// two moments and none after.
    fn first_data(&mut self, cx: &mut Context<Self>) -> Body {
        let waited = self.born.elapsed();
        let body = empty::layout(&Facts { loaded: self.last.is_some(), waited, error: None, rows: 1, query: "" }).body;
        if self.last.is_none() && !self.wait_armed && let Some(wait) = empty::next_change(waited) {
            self.wait_armed = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.wait_armed = false;
                    cx.notify();
                });
            })
            .detach();
        }
        body
    }

    /// The graphics memory of the latest snapshot, and the open panel's hour that charts it.
    fn refresh_gpu_memory(&mut self) {
        self.gpu_memory = self.last.as_deref().and_then(|s| Usage::of(s, self.hardware.as_deref()));
        self.hour = self.expanded.and_then(|d| perf::Hour::of(&self.charts.shown.histories, d, self.gpu_memory.as_ref()));
    }

    /// The charts' data from the histories as they stand now; done once per sample.
    fn rebuild_readings(&mut self) {
        let devices = devices(self.last.as_deref());
        self.readings = devices.iter().map(|&d| (d, self.charts.shown.histories.reading(d))).collect();
        self.refresh_core_charts();
        self.refresh_gpu_memory();
        self.charts.shown.power.rebuild(self.expanded == Some(Device::Power));
        // a disk taken out leaves its caches behind otherwise
        self.panel_caches.retain(|d, _| devices.contains(d));
        for &d in &devices {
            self.panel_caches.entry(d).or_default();
        }
    }

    /// Asks for the next frame of the flowing charts, if one is due: the display's next, or one after a wait.
    /// Nothing is asked for when the charts are still (nothing arrived yet, or paused, or animations are off), so a
    /// window with nothing moving draws nothing.
    fn drive_flow(&mut self, mode: ChartMode, now: Instant, window: &mut Window, cx: &mut Context<Self>) {
        match self.flow.frame_after(mode, now, self.px_per_step) {
            Frame::None => {}
            Frame::Next => window.request_animation_frame(),
            Frame::After(wait) => {
                if !self.flow_armed {
                    self.flow_armed = true;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |this, cx| {
                            this.flow_armed = false;
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
        }
    }

    /// The charts glide: rustyfiles' Animations setting allows motion, and with "system" Windows' animation effects.
    fn motion(&self, cx: &App) -> bool {
        match self.sources.rf.animations {
            crate::look::rf_settings::Animations::On => true,
            crate::look::rf_settings::Animations::Off => false,
            crate::look::rf_settings::Animations::System => !cx.reduce_motion(),
        }
    }

    pub fn set_shortcut(&mut self, state: crate::win::shortcut::State, cx: &mut Context<Self>) {
        self.shortcut = Some(state);
        cx.notify();
    }

    fn open_search_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.entity().downgrade();
        let dialog = cx.new(|cx| crate::search::SearchDialog::new(self.search.clone(), owner, window, cx));
        window.open_dialog(cx, move |d, _, cx| d.bg(cx.theme().popover).title(text::search_engine()).w(px(440.)).child(dialog.clone()));
    }

    /// The dialog that records the shortcut key, starting from the key the Start menu shortcut has now.
    pub fn open_shortcut_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = match &self.shortcut {
            Some(crate::win::shortcut::State::Ours(key)) => *key,
            _ => None,
        };
        let owner = cx.entity().downgrade();
        let dialog = cx.new(|cx| crate::shortcut::ShortcutDialog::new(saved, owner, cx));
        let content = dialog.clone();
        // (on the menus' solid ground, as every dialog here: the window's own is see-through, 57)
        window.open_dialog(cx, move |d, _, cx| d.bg(cx.theme().popover).title(text::shortcut_key()).w(px(440.)).child(content.clone()));
        // after the dialog has taken focus for itself, so the keys pressed next go to the recorder
        dialog.update(cx, |d, cx| d.focus(window, cx));
    }

    /// The sidebar's elevation row: starts this program again elevated and quits this window when the start
    /// succeeded (the shared elevated helper in `win::elevate`).
    pub fn relaunch_elevated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let job = crate::blocking::run("hypertask-elevate", crate::win::shell::relaunch_elevated);
        cx.spawn_in(window, async move |_, cx| {
            let started = job.await.unwrap_or(false);
            let _ = cx.update(|window, cx| {
                if started {
                    cx.quit();
                } else {
                    window.push_notification(Notification::warning(text::elevation_cancelled()), cx);
                }
            });
        })
        .detach();
    }

    /// Another program can change what the taskbar opens while HyperTask is in the background (40).
    fn refresh_replacement(&mut self, cx: &mut Context<Self>) {
        // The permission prompt can bring us back before the helper has finished. Its own read follows the change.
        if self.changing_replacement {
            return;
        }
        let read = crate::blocking::run("hypertask-ifeo-read", crate::win::replace::replacement);
        // Dropping the previous task stops a slower read from putting the old checkmark back.
        self.replacement_read = Some(cx.spawn(async move |this, cx| {
            let state = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.replacement != state {
                    this.replacement = state;
                    cx.notify();
                }
            });
        }));
    }

    /// The title bar's Task Manager replacement menu (gelenmedya/hypertask#1): confirms first, because the change
    /// is system-wide and needs administrator rights, then runs the elevated helper (`crate::elevate`) on a
    /// background thread and reports how it ended. The state shown comes from the field (`self.replacement`),
    /// re-read in the background after the toggle settles — a declined prompt or a refused write shows the
    /// truth again rather than a remembered guess, and the registry is never read on the UI thread.
    pub fn toggle_task_manager_replacement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (enable, title) = match &self.replacement {
            Some(crate::win::replace::Replacement::Ours { .. }) => (false, text::confirm_restore_task_manager()),
            Some(crate::win::replace::Replacement::Other { value }) => {
                let value = value.clone();
                window.push_notification(Notification::warning(text::replacement_other(&value)), cx);
                return;
            }
            Some(crate::win::replace::Replacement::Windows) => (true, text::confirm_replace_task_manager()),
            // not read yet (or the read failed): nothing honest to offer yet
            None => return,
        };
        let title: SharedString = title.into();
        let lang = crate::i18n::active_tag();
        let theme = self.sources.rf.theme.code().to_string();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            let lang = lang.clone();
            let theme = theme.clone();
            alert
                .bg(cx.theme().popover)
                .title(title.clone())
                .show_cancel(true)
                .cancel_text(text::cancel())
                .on_ok(move |_, window, cx| {
                    let lang = lang.clone();
                    let theme = theme.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.replacement_read = None;
                        this.replacement = None;
                        this.changing_replacement = true;
                        cx.notify();
                        let toggle = if enable { crate::elevate::Toggle::Replace } else { crate::elevate::Toggle::Restore };
                        let job = crate::blocking::run("hypertask-replace", move || {
                            crate::elevate::run_toggle(toggle, Some(&lang), Some(&theme))
                        });
                        cx.spawn_in(window, async move |this, cx| {
                            let outcome = job.await.unwrap_or(crate::elevate::Outcome::Declined);
                            // whatever the helper reported, read the registry's truth back in the background
                            let fresh = crate::blocking::run("hypertask-ifeo-read", crate::win::replace::replacement);
                            let state = fresh.await;
                            let outcome = outcome.verified(toggle, state.as_ref());
                            let _ = cx.update(|window, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.changing_replacement = false;
                                    this.replacement = state;
                                    cx.notify();
                                });
                                match outcome {
                                    crate::elevate::Outcome::Done => {
                                        let note = if enable {
                                            Notification::success(text::task_manager_replaced())
                                        } else {
                                            Notification::success(text::task_manager_restored())
                                        };
                                        window.push_notification(note, cx);
                                    }
                                    crate::elevate::Outcome::Declined => {
                                        window.push_notification(Notification::warning(text::replacement_cancelled()), cx);
                                    }
                                    crate::elevate::Outcome::Refused => {
                                        window.push_notification(Notification::error(text::replacement_failed()), cx);
                                    }
                                }
                            });
                        })
                        .detach();
                    });
                    true
                })
        });
    }

    /// The sidebar's "Open Windows Task Manager" row: starts the real Task Manager past the IFEO value
    /// (`win::shell::open_windows_task_manager`), in the background, and reports a failure as a toast. For
    /// an administrator account running unelevated that start is refused with `ERROR_ELEVATION_REQUIRED`,
    /// and `win::shell` falls back to the elevated helper (`--open-task-manager`) behind the usual UAC
    /// prompt. Taken from #14, which does the same replacement; this PR folds it in so #14 can close in
    /// favour of it.
    pub fn open_windows_task_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let job =
            crate::blocking::run("hypertask-win-taskmgr", crate::win::shell::open_windows_task_manager);
        cx.spawn_in(window, async move |_, cx| {
            let Some(Err(why)) = job.await else { return };
            let _ = cx.update(|window, cx| match why {
                // Declining the UAC prompt changed nothing: say it was not opened, not that a change
                // was cancelled.
                crate::win::shell::OpenError::Declined => {
                    window.push_notification(Notification::warning(text::taskmgr_not_opened()), cx);
                }
                crate::win::shell::OpenError::Failed(why) => {
                    window.push_notification(Notification::error(text::open_taskmgr_failed(&why)), cx);
                }
            });
        })
        .detach();
    }
}

/// Seconds since 1970: the power history's minutes are wall-clock minutes, so a restart lands in the right one.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Where the window is, as the state keeps it: a maximized window keeps the place it returns to.
fn window_state(window: &Window) -> SavedWindow {
    let (b, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) | WindowBounds::Fullscreen(b) => (b, false),
        WindowBounds::Maximized(b) => (b, true),
    };
    SavedWindow {
        rect: Rect {
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            w: f32::from(b.size.width),
            h: f32::from(b.size.height),
        },
        maximized,
    }
}

impl TaskManager {
    /// The title bar's own part, as rustyfiles lays its out: the rail's button at the left with the program's icon and
    /// name, and on the right, before the window's buttons, what used to crowd the rail's foot: the Task Manager
    /// replacement (one menu), the shortcut key and the restart as administrator, each an icon with its name as a
    /// tooltip.
    fn title_bar(
        &self,
        toggle: bool,
        turn: f32,
        shortcut: Option<String>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
        use gpui_kit::component::{Icon, IconName, Sizable as _};
        let p = look.palette;
        let collapsed = rail::mode(f32::MAX, self.rail_collapsed) == rail::Mode::Collapsed;
        let rail_button = toggle.then(|| {
            let tip = if collapsed { text::expand_rail() } else { text::collapse_rail() };
            div()
                .id("rail-toggle")
                .occlude()
                .size(px(28.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                // the panel turns half way round on a little bounce as the rail closes, and back as it opens
                .child(
                    svg()
                        .path("icons/panel-left-close.svg")
                        .size(px(16.))
                        .text_color(p.text_secondary)
                        .with_transformation(Transformation::rotate(radians(std::f32::consts::PI * turn))),
                )
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx))
                // stop the title bar from treating the press as a window drag (issue 43)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_rail(cx)))
        });
        let left = h_flex()
            .gap_2()
            .children(rail_button)
            // the program's icon, the one the taskbar shows
            .child(img(logo()).size(px(16.)).flex_none())
            // the name as rustyfiles writes its own: lower case, bold
            .child(div().text_sm().font_weight(FontWeight::BOLD).child(text::app_wordmark()));

        let this = cx.entity().downgrade();
        let replacement = self.replacement.clone();
        let skip_end_confirm = self.skip_end_confirm;
        let record_while_closed = self.record_while_closed;
        let engine = self.search.label();
        let task_manager = Button::new("task-manager-menu")
            .icon(Icon::new(IconName::Info).path("icons/app-window.svg"))
            .ghost()
            .small()
            .tooltip(text::task_manager_settings())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                use crate::win::replace::Replacement;
                let replace_item = match &replacement {
                    Some(Replacement::Ours { .. }) => Some(
                        PopupMenuItem::new(text::restore_task_manager())
                            .icon(Icon::new(IconName::Check))
                            .on_click({
                                let this = this.clone();
                                move |_, window, cx| {
                                    let _ = this.update(cx, |t, cx| t.toggle_task_manager_replacement(window, cx));
                                }
                            }),
                    ),
                    Some(Replacement::Windows) => Some(
                        PopupMenuItem::new(text::replace_task_manager())
                            .icon(Icon::new(IconName::Info).path("icons/shield.svg"))
                            .on_click({
                                let this = this.clone();
                                move |_, window, cx| {
                                    let _ = this.update(cx, |t, cx| t.toggle_task_manager_replacement(window, cx));
                                }
                            }),
                    ),
                    // another program owns the replacement: said, not changed
                    Some(Replacement::Other { value }) => {
                        Some(PopupMenuItem::new(text::replacement_other(value)).disabled(true))
                    }
                    // not read yet: nothing to offer rather than a guess
                    None => None,
                };
                let open_real = PopupMenuItem::new(text::open_windows_task_manager())
                    .icon(Icon::new(IconName::Info).path("icons/external-link.svg"))
                    .on_click({
                        let this = this.clone();
                        move |_, window, cx| {
                            let _ = this.update(cx, |t, cx| t.open_windows_task_manager(window, cx));
                        }
                    });
                let menu = match replace_item {
                    Some(item) => menu.item(item),
                    None => menu,
                };
                let search_item = PopupMenuItem::new(text::detail(text::search_engine(), engine))
                    .icon(Icon::new(IconName::Search))
                    .on_click({
                        let this = this.clone();
                        move |_, window, cx| {
                            let _ = this.update(cx, |t, cx| t.open_search_dialog(window, cx));
                        }
                    });
                let skip_item = PopupMenuItem::new(text::skip_end_confirm())
                    .checked(skip_end_confirm)
                    .on_click({
                        let this = this.clone();
                        move |_, _, cx| {
                            let _ = this.update(cx, |t, cx| t.toggle_skip_end_confirm(cx));
                        }
                    });
                let record_item = PopupMenuItem::new(text::record_while_closed())
                    .checked(record_while_closed)
                    .on_click({
                        let this = this.clone();
                        move |_, _, cx| {
                            let _ = this.update(cx, |t, cx| {
                                t.record_while_closed = !t.record_while_closed;
                                t.schedule_save(cx);
                                cx.notify();
                            });
                        }
                    });
                menu.item(open_real).separator().item(search_item).item(skip_item).item(record_item)
            });
        let shortcut_tip: SharedString = match shortcut {
            Some(key) => text::shortcut_key_is(&key).into(),
            None => text::shortcut_key().into(),
        };
        let shortcut_button = Button::new("shortcut-key")
            .icon(Icon::new(IconName::Info).path("icons/keyboard.svg"))
            .ghost()
            .small()
            .tooltip(shortcut_tip)
            .on_click(cx.listener(|this, _, window, cx| this.open_shortcut_dialog(window, cx)));
        let elevate = (!self.elevated).then(|| {
            Button::new("elevate")
                .icon(Icon::new(IconName::Info).path("icons/shield.svg"))
                .ghost()
                .small()
                .tooltip(text::run_as_admin())
                .on_click(cx.listener(|this, _, window, cx| this.relaunch_elevated(window, cx)))
        });
        // (`occlude`: the title bar under them is not under the pointer then. Without it Windows took a press on them for one on the
        // title bar, to move the window by, and the buttons did nothing)
        let right = h_flex().occlude().gap_1().mr_2().child(task_manager).child(shortcut_button).children(elevate);
        h_flex().w_full().pr_1().justify_between().child(left).child(right).into_any_element()
    }
}

/// How wide the longest page name is in the font and size in use (the window's text is `text_sm`, 0.875 of a rem).
fn widest_page_name(window: &Window, cx: &App) -> f32 {
    let font = Font { family: cx.theme().font_family.clone(), ..window.text_style().font() };
    Page::ALL
        .into_iter()
        .map(|page| {
            let name = SharedString::from(page.label());
            let run = TextRun { len: name.len(), font: font.clone(), color: black(), background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(name, window.rem_size() * 0.875, &[run], None).width)
        })
        .fold(0., f32::max)
}

impl Render for TaskManager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        // with animations off a chart changes once per sample and does not flow
        let motion = self.motion(cx);
        let mode = if motion { self.chart_mode } else { ChartMode::Off };
        // and the table's rows jump to their places instead of sliding
        self.processes.update(cx, |p, cx| p.set_motion(motion, cx));
        self.services.update(cx, |s, _| s.set_motion(motion));
        self.startup.update(cx, |s, _| s.set_motion(motion));
        self.connections.update(cx, |s, _| s.set_motion(motion));
        let drawing = Drawing {
            slide: if mode == ChartMode::Off { 0.0 } else { self.flow.slide_at(now) },
            snap: mode == ChartMode::PowerSaving,
            widest_step: self.widest_step.clone(),
        };
        // the charts of the last frame have told how far they move in a step
        let step = self.widest_step.replace(0.0);
        if step > 0.0 {
            self.px_per_step = step;
        }
        // The Now strip folds away when fewer than ten rows would fit under it, and opens again by a spring.
        let animate = self.motion(cx) && self.page == Page::Processes;
        self.strip_clock.tick(now);
        let clock = self.strip_clock.now();
        let want = strip::wanted_height(self.strip_mode, f32::from(window.viewport_size().height));
        self.strip_height.set_target(want, clock, animate);
        let strip_h = self.strip_height.value(clock);
        if animate && self.strip_height.running(clock) {
            window.request_animation_frame();
        }
        // the charts are drawn, and frames asked for, only where one is on screen
        let charts_shown = match self.page {
            Page::Performance => true,
            Page::Processes => strip_h > 0.5,
            _ => false,
        };
        if charts_shown {
            self.drive_flow(mode, now, window, cx);
        }
        let first_data = self.first_data(cx);
        // the skeleton's sheen moves: frames, but only while it is on screen
        if self.page == Page::Performance && empty::needs_frames(&first_data, motion) {
            window.request_animation_frame();
        }
        let look = self.look;
        let p = look.palette;
        let page = match self.page {
            // cached: the flowing charts redraw the window every frame, and the tables, which haven't changed, are
            // then taken from the previous frame instead of laid out again
            Page::Processes => {
                let strip = (strip_h > 0.5).then(|| {
                    strip::render(
                        StripState {
                            snap: self.last.as_deref(),
                            readings: &self.readings,
                            caches: &self.strip_caches,
                            drawing: drawing.clone(),
                            sort: self.view.1,
                            height: strip_h,
                            hot: std::array::from_fn(|i| self.hot[i].on()),
                            gpu_memory: self.gpu_memory.as_ref(),
                            gpu_view: self.gpu_view,
                            gpu_load: self.charts.shown.histories.gpu.last(),
                        },
                        &look,
                        cx,
                    )
                });
                v_flex()
                    .size_full()
                    .children(strip)
                    .child(div().flex_1().min_h_0().child(self.processes.clone().cached(StyleRefinement::default().size_full())))
                    .into_any_element()
            }
            Page::Services => self.services.clone().cached(StyleRefinement::default().size_full()).into_any_element(),
            Page::Startup => self.startup.clone().cached(StyleRefinement::default().size_full()).into_any_element(),
            Page::Connections => self.connections.clone().cached(StyleRefinement::default().size_full()).into_any_element(),
            Page::Sensors => {
                let mhz = self.last.as_deref().and_then(|s| s.devices.cpu_mhz);
                self.sensors.update(cx, |s, cx| s.set_cpu_mhz(mhz, cx));
                self.sensors.clone().into_any_element()
            }
            // built only while open: a hidden page does no work
            Page::Performance => perf::render(
                PerfState {
                    window_width: f32::from(window.viewport_size().width),
                    readings: &self.readings,
                    drawing,
                    caches: &self.panel_caches,
                    memory_caches: &self.memory_caches,
                    gpu_memory: self.gpu_memory.as_ref(),
                    hardware: self.hardware.as_deref(),
                    snap: self.last.as_deref(),
                    expanded: self.expanded,
                    logical_processors: self.logical_processors,
                    core_charts: &self.core_charts,
                    hour: self.hour.as_ref(),
                    sizes: &self.chart_sizes,
                    power: &self.charts.shown.power,
                    first_data,
                    sheen: crate::skeleton::phase_now(motion),
                },
                &look,
                &self.perf_focus.clone(),
                cx,
            ),
        };
        let width = f32::from(window.viewport_size().width);
        let rail_mode = rail::mode(width, self.rail_collapsed);
        // The rail's width, its pill and the page coming in move on springs, as inalterm's sidebar does; frames are
        // asked for only while one of them moves.
        let ui_animate = self.motion(cx);
        self.ui_clock.tick(now);
        let t = self.ui_clock.now();
        let toggle = width >= rail::COLLAPSE_BELOW;
        let wide = rail_mode == rail::Mode::Expanded;
        self.rail_width.set_target(if wide { rail::expanded(widest_page_name(window, cx)) } else { rail::COLLAPSED }, t, ui_animate);
        self.rail_pill.set_target(rail::pill_top(page_index(self.page)), t, ui_animate);
        self.rail_turn.set_target(if wide { 0. } else { 1. }, t, ui_animate);
        if [&self.rail_width, &self.rail_pill, &self.rail_turn, &self.page_in].iter().any(|m| m.running(t)) {
            window.request_animation_frame();
        }
        let page_in = self.page_in.value(t);
        let shortcut_label = match &self.shortcut {
            Some(crate::win::shortcut::State::Ours(Some(key))) => Some(key.label()),
            _ => None,
        };
        let rail = rail::render(
            RailState {
                page: self.page,
                mode: rail_mode,
                focus: &self.rail_focus,
                width: self.rail_width.value(t),
                pill_top: self.rail_pill.value(t),
            },
            &look,
            cx,
        );
        let (side, bottom) = if rail_mode == rail::Mode::Bottom { (None, Some(rail)) } else { (Some(rail), None) };
        let status = statusbar::render(
            StatusState {
                snap: self.last.as_deref(),
                paused: self.charts.paused(),
                elevated: self.elevated,
                // the order of the table's rows is said only where there is a table
                sorting_held: (self.page == Page::Processes).then(|| self.processes.read(cx).sorting_held(cx)),
            },
            &look,
            cx,
        );
        v_flex()
            .size_full()
            .relative()
            .key_context(keys::CONTEXT)
            .on_action(cx.listener(|this, _: &keys::GoPage1, w, cx| this.go_digit(1, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage2, w, cx| this.go_digit(2, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage3, w, cx| this.go_digit(3, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage4, w, cx| this.go_digit(4, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage5, w, cx| this.go_digit(5, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage6, w, cx| this.go_digit(6, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage7, w, cx| this.go_digit(7, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage8, w, cx| this.go_digit(8, w, cx)))
            .on_action(cx.listener(|this, _: &keys::GoPage9, w, cx| this.go_digit(9, w, cx)))
            .on_action(cx.listener(|this, _: &keys::NextPage, w, cx| {
                let next = keys::cycle(this.page, true);
                this.open(next, w, cx);
            }))
            .on_action(cx.listener(|this, _: &keys::PrevPage, w, cx| {
                let prev = keys::cycle(this.page, false);
                this.open(prev, w, cx);
            }))
            .on_action(cx.listener(|this, _: &keys::FocusSearch, w, cx| this.focus_search(w, cx)))
            .on_action(cx.listener(|this, _: &keys::OpenPalette, w, cx| this.toggle_palette(w, cx)))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                this.ctrl_changed(ev.modifiers.control, cx)
            }))
            .bg(p.window_bg)
            .text_color(p.text)
            .text_sm()
            // every number in tabular digits: with a font such as Cal Sans the pair "7." is kerned so close that
            // "37.3 MB" read as "373 MB" and "127.0.0.1" as "1270.0.1"; a task manager's numbers must read right
            .font_features(text::tabular_digits())
            // first, so it hears a press of the wheel before the page does
            .children(rf_ui::wheel_pan::in_window(window, cx))
            .child(
                TitleBar::new()
                    .bg(p.titlebar_bg)
                    .border_color(p.divider)
                    .child(self.title_bar(toggle, self.rail_turn.value(t), shortcut_label, &look, cx)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .children(side)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(p.content_bg)
                            // a page that was just opened rises 10 px into place as it fades up
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .relative()
                                    .top(px((1. - page_in) * 10.))
                                    .opacity(page_in.clamp(0., 1.))
                                    .child(page),
                            ),
                    ),
            )
            .children(bottom)
            .child(status)
            // over everything, the title bar included
            .children(self.palette.clone())
    }
}

/// The icon (assets/hypertask.ico) at 64 px, as raw BGRA pixels: the build decodes no PNG, and GPUI's RenderImage
/// takes BGRA in an RGBA container, as the exe icons do (`icons.rs`).
fn logo() -> Arc<RenderImage> {
    static LOGO: std::sync::LazyLock<Arc<RenderImage>> = std::sync::LazyLock::new(|| {
        const SIZE: u32 = 64;
        let pixels = include_bytes!("../assets/hypertask-64.bgra").to_vec();
        let buf = image::RgbaImage::from_raw(SIZE, SIZE, pixels).expect("64 x 64 x 4 bytes");
        Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
    });
    LOGO.clone()
}

/// Where `page` stands in the rail, counted from 0.
fn page_index(page: Page) -> usize {
    Page::ALL.iter().position(|p| *p == page).unwrap_or(0)
}

/// The window's HWND (0 elsewhere or without one), for HyperGlass and the picker.
pub fn hwnd_of(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::Page;

    #[test]
    fn a_saved_page_name_reads_back_and_a_strange_one_does_not() {
        for page in Page::ALL {
            assert_eq!(Page::from_key(page.key()), Some(page));
        }
        assert_eq!(Page::from_key("history"), None);
        assert_eq!(Page::from_key(""), None);
    }

    #[test]
    fn every_page_has_its_own_name_and_element_id() {
        for (i, a) in Page::ALL.iter().enumerate() {
            for b in &Page::ALL[i + 1..] {
                assert_ne!(a.key(), b.key());
                assert_ne!(a.id(), b.id());
                assert_ne!(a.icon(), b.icon());
            }
        }
    }
}

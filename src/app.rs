//! The main window: tabs, the active page and the status bar. It owns the collector's receiving
//! end and forwards each snapshot to the pages.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

use crate::collector;
use crate::format;
use crate::history::Histories;
use crate::look::rf_settings::ThemePref;
use crate::look::{self, Look, Sources};
use crate::perf::{self, PerfState};
use crate::procs::view::ProcessesView;
use crate::sidebar::{self, Card, SidebarState};
use crate::snapshot::Snapshot;
use crate::text;

/// The pages of the main area, in sidebar order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Processes,
    Performance,
    Startup,
    Services,
    Connections,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Processes,
        Page::Performance,
        Page::Startup,
        Page::Services,
        Page::Connections,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Processes => text::tab_processes(),
            Page::Performance => text::tab_performance(),
            Page::Startup => text::tab_startup(),
            Page::Services => text::tab_services(),
            Page::Connections => text::tab_connections(),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Page::Processes => "page-processes",
            Page::Performance => "page-performance",
            Page::Startup => "page-startup",
            Page::Services => "page-services",
            Page::Connections => "page-connections",
        }
    }
}

/// A device with its own card in the sidebar and its own panel on the Performance page. Each physical disk is one,
/// by Windows' number for it, as in Task Manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    Cpu,
    Memory,
    Disk(u32),
    Network,
    Gpu,
}

impl Device {
    /// A number of its own, for element ids.
    pub fn id(self) -> usize {
        match self {
            Device::Cpu => 0,
            Device::Memory => 1,
            Device::Network => 2,
            Device::Gpu => 3,
            Device::Disk(n) => 100 + n as usize,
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

/// A device's name on its card and panel: "Disk 1 (C:)" for a disk.
pub fn device_label(device: Device, snap: Option<&Snapshot>) -> String {
    match device {
        Device::Cpu => text::card_cpu().into(),
        Device::Memory => text::card_memory().into(),
        Device::Network => text::card_network().into(),
        Device::Gpu => text::card_gpu().into(),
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
    }
}

/// The glide's frame interval: 30 frames a second is smooth for a line moving a few pixels.
const GLIDE_FRAME: std::time::Duration = std::time::Duration::from_millis(33);

pub struct TaskManager {
    page: Page,
    processes: Entity<ProcessesView>,
    services: Entity<crate::services::ServicesView>,
    connections: Entity<crate::connections::ConnectionsView>,
    last: Option<Arc<Snapshot>>,
    elevated: bool,
    look: Look,
    sources: Sources,
    histories: Histories,
    /// What the machine is (processor, memory, graphics, network), read once in the background.
    hardware: Option<Arc<crate::win::hwinfo::Hardware>>,
    /// When the last snapshot came: the charts glide a step from it (see `history::slide`).
    pushed_at: Option<std::time::Instant>,
    /// The Performance panel shown open (full width, with details).
    expanded: Option<Device>,
    perf_focus: FocusHandle,
    /// Where the sidebar's card list is scrolled to, kept between frames.
    sidebar_scroll: ScrollHandle,
    /// HyperTask's Start menu shortcut and its key (issue 1); `None` until it has been read.
    shortcut: Option<crate::win::shortcut::State>,
}

impl TaskManager {
    pub fn new(theme_arg: Option<ThemePref>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // the look first: the components created below read gpui-kit's theme. Until the watcher has read rustyfiles'
        // settings, the theme rustyfiles passed is used, so the first frame is already in the right colours.
        let mut sources = Sources::default();
        sources.rf.theme = theme_arg.unwrap_or_default();
        let look = look::resolve(&sources, look::is_dark(window.appearance()));
        look::apply(&look, window, cx);

        let mut look_sources = look::watch::watch(theme_arg);
        cx.spawn_in(window, async move |this, cx| {
            while let Some(sources) = look_sources.next().await {
                let alive = this.update_in(cx, |this, window, cx| {
                    this.sources = sources;
                    this.refresh_look(window, cx);
                });
                if alive.is_err() {
                    break; // dropping the receiver stops the watcher
                }
            }
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| this.refresh_look(window, cx))
            .detach();

        let elevated = crate::win::shell::is_elevated();
        let processes = cx.new(|cx| ProcessesView::new(elevated, window, cx));
        processes.update(cx, |p, cx| p.set_look(&look, cx));
        let services = cx.new(|cx| crate::services::ServicesView::new(elevated, window, cx));
        services.update(cx, |s, cx| s.set_look(&look, cx));
        let connections = cx.new(|cx| crate::connections::ConnectionsView::new(window, cx));
        connections.update(cx, |c, cx| c.set_look(&look, cx));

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
                let _ = this.update(cx, |this, cx| {
                    this.hardware = Some(Arc::new(hw));
                    cx.notify();
                });
            }
        })
        .detach();

        let mut snapshots = collector::spawn();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(snap) = snapshots.next().await {
                let alive = this.update_in(cx, |this, window, cx| {
                    // Ctrl held keeps the process rows in place (issue 17). Read from the window's modifier state at
                    // each snapshot rather than from key events, which reach only the focused element; an inactive
                    // window never holds, so a Ctrl let go elsewhere can't leave the list stuck.
                    let hold = window.is_window_active() && window.modifiers().control;
                    this.processes.update(cx, |p, cx| p.apply(snap.clone(), hold, cx));
                    // process names for the Connections tab (empty while it is hidden, so this costs nothing then)
                    this.connections.update(cx, |c, cx| c.set_snapshot_names(&snap, cx));
                    this.histories.push(&snap);
                    this.last = Some(snap);
                    this.pushed_at = Some(std::time::Instant::now());
                    cx.notify();
                    this.motion(cx)
                });
                let Ok(motion) = alive else {
                    break; // dropping the receiver stops the collector
                };
                // The glide: a redraw every GLIDE_FRAME until it settles, not one per display frame, so the charts
                // move smoothly at a fraction of the cost (the tables are cached and not laid out again).
                if motion {
                    let mut left = crate::history::SLIDE;
                    while !left.is_zero() {
                        cx.background_executor().timer(GLIDE_FRAME).await;
                        left = left.saturating_sub(GLIDE_FRAME);
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .detach();

        // A stalled collector sends nothing, so nothing would redraw: tick once a second, but redraw only while the
        // data is stale (the warning counts the seconds). Fresh data redraws on its own when a snapshot arrives.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    if this
                        .last
                        .as_ref()
                        .is_some_and(|s| is_stale(s.taken.elapsed()))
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

        Self {
            page: Page::Processes,
            processes,
            services,
            connections,
            last: None,
            elevated,
            look,
            sources,
            histories: Histories::default(),
            hardware: None,
            pushed_at: None,
            expanded: None,
            perf_focus: cx.focus_handle(),
            sidebar_scroll: ScrollHandle::new(),
            shortcut: None,
        }
    }

    fn refresh_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = look::resolve(&self.sources, look::is_dark(window.appearance()));
        if next != self.look {
            self.look = next;
            look::apply(&next, window, cx);
            self.processes.update(cx, |p, cx| p.set_look(&next, cx));
            self.services.update(cx, |s, cx| s.set_look(&next, cx));
            self.connections.update(cx, |c, cx| c.set_look(&next, cx));
            cx.notify();
        }
    }

    pub fn open(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.services.update(cx, |s, cx| s.set_shown(page == Page::Services, cx));
        self.connections.update(cx, |c, cx| c.set_shown(page == Page::Connections, cx));
        cx.notify();
    }

    /// A sidebar card was clicked: its device on the Performance page.
    pub fn open_device(&mut self, device: Device, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = Some(device);
        // so Esc closes the panel the card opened
        window.focus(&self.perf_focus, cx);
        self.open(Page::Performance, cx);
    }

    pub fn toggle_panel(&mut self, device: Device, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = (self.expanded != Some(device)).then_some(device);
        // Esc closes the open panel: the page needs the keyboard focus for that
        window.focus(&self.perf_focus, cx);
        cx.notify();
    }

    pub fn collapse_panel(&mut self, cx: &mut Context<Self>) {
        self.expanded = None;
        cx.notify();
    }

    fn cards(&self) -> Vec<Card> {
        let snap = self.last.as_deref();
        devices(snap)
            .into_iter()
            .map(|device| {
                let r = self.histories.reading(device);
                Card {
                    device,
                    label: device_label(device, snap),
                    value: r.value,
                    color: device_color(device, &self.look.metrics),
                    chart: r.chart,
                }
            })
            .collect()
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

    /// The dialog that records the shortcut key, starting from the key the Start menu shortcut has now.
    pub fn open_shortcut_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = match &self.shortcut {
            Some(crate::win::shortcut::State::Ours(key)) => *key,
            _ => None,
        };
        let owner = cx.entity().downgrade();
        let dialog = cx.new(|cx| crate::shortcut::ShortcutDialog::new(saved, owner, cx));
        let content = dialog.clone();
        window.open_dialog(cx, move |d, _, _| d.title(text::shortcut_key()).w(px(440.)).child(content.clone()));
        // after the dialog has taken focus for itself, so the keys pressed next go to the recorder
        dialog.update(cx, |d, cx| d.focus(window, cx));
    }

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

    fn status_bar(&self) -> AnyElement {
        let p = self.look.palette;
        let mut left = h_flex().gap_4();
        let mut right = h_flex().text_color(p.text_tertiary);
        match &self.last {
            None => left = left.child(text::collecting()),
            Some(s) => {
                left = left
                    .child(text::processes_count(s.procs.len()))
                    .child(text::threads_count(&s.threads.to_string()));
                let age = s.taken.elapsed();
                right = if is_stale(age) {
                    right
                        .text_color(self.look.metrics.warm)
                        .child(text::stale_data(age.as_secs()))
                } else {
                    let own = s.procs.iter().find(|p| p.pid == std::process::id());
                    let usage = own.map(|o| {
                        text::own_usage(&format::percent(o.cpu), &format::bytes(o.memory))
                    });
                    right.child(match usage {
                        Some(u) => format!("{} · {u}", text::collect_time(s.collect_ms)),
                        None => text::collect_time(s.collect_ms),
                    })
                };
            }
        }
        h_flex()
            .px_3()
            .py_1()
            .gap_4()
            .border_t_1()
            .border_color(p.divider)
            .text_xs()
            .text_color(p.text_secondary)
            .child(left)
            .child(div().flex_1())
            .child(right)
            .into_any_element()
    }
}

impl Render for TaskManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let slide = match self.pushed_at {
            Some(t) if self.motion(cx) => crate::history::slide(t.elapsed()),
            _ => 0.0,
        };
        let look = self.look;
        let p = look.palette;
        let page = match self.page {
            // cached: the charts' glide redraws the window every frame for a moment after each snapshot, and the
            // tables, which haven't changed, are then taken from the previous frame instead of laid out again
            Page::Processes => self.processes.clone().cached(StyleRefinement::default().size_full()).into_any_element(),
            Page::Services => self.services.clone().cached(StyleRefinement::default().size_full()).into_any_element(),
            Page::Connections => self
                .connections
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            // built only while open: a hidden page does no work
            Page::Performance => perf::render(
                PerfState {
                    histories: &self.histories,
                    slide,
                    hardware: self.hardware.as_deref(),
                    snap: self.last.as_deref(),
                    expanded: self.expanded,
                },
                &look,
                &self.perf_focus.clone(),
                cx,
            ),
            other => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.text_secondary)
                .child(text::not_built_yet(other.label()))
                .into_any_element(),
        };
        let sidebar = sidebar::render(
            SidebarState {
                page: self.page,
                elevated: self.elevated,
                cards: self.cards(),
                slide,
                scroll: self.sidebar_scroll.clone(),
                shortcut: match &self.shortcut {
                    Some(crate::win::shortcut::State::Ours(Some(key))) => Some(key.label()),
                    _ => None,
                },
            },
            &look,
            cx,
        );
        let status = self.status_bar();
        v_flex()
            .size_full()
            .bg(p.window_bg)
            .text_color(p.text)
            .text_sm()
            .child(
                TitleBar::new()
                    .bg(p.titlebar_bg)
                    .border_color(p.divider)
                    .child(
                        h_flex()
                            .gap_2()
                            // the program's icon, the one the taskbar shows
                            .child(img(logo()).size(px(16.)).flex_none())
                            .child(div().text_sm().child(text::app_name())),
                    ),
            )
            .child(
                h_flex().flex_1().min_h_0().child(sidebar).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .bg(p.content_bg)
                        .child(div().flex_1().min_h_0().child(page))
                        .child(status),
                ),
            )
    }
}

/// Three missed collections in a row: the numbers on screen are old.
fn is_stale(age: Duration) -> bool {
    age > collector::INTERVAL * 3
}

/// Memory in use as a share of physical memory, 0..=100.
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

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{Duration, collector, is_stale};

    #[test]
    fn data_goes_stale_after_three_missed_collections() {
        assert!(!is_stale(collector::INTERVAL * 3));
        assert!(is_stale(collector::INTERVAL * 3 + Duration::from_millis(1)));
        assert!(!is_stale(Duration::ZERO));
    }
}

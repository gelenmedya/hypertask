//! "Find a window's process": the crosshair button of the Processes tab. While it is on, a see-through window of
//! HyperTask's own lies over each monitor: it takes the click, so nothing is pressed in the program being pointed at,
//! and it draws a frame round the window under the pointer and a badge that says whose it is. There is no mouse or
//! keyboard hook, and none of this exists while nobody is picking.
//!
//! An invisible window that swallows clicks must never be left behind. The windows belong to the `Picker`, which the
//! main window alone owns: when it goes, for whatever reason, they go. It ends on a choice, Esc, the right button, the
//! keyboard going to another program, a minute without the pointer moving, and HyperTask closing.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc as fmpsc;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{TaskManager, hwnd_of};
use crate::look::Look;
use crate::snapshot::{ProcInfo, Snapshot};
use crate::win::pick::{Area, Cloak, Found, content_origin, keep_taskbar, window_at};
use crate::{format, text};

/// Picking ends by itself when the pointer has not moved for this long.
const PATIENCE: Duration = Duration::from_secs(60);
/// How often the window under a resting pointer is looked up again: it may have moved, closed or opened meanwhile, and
/// the badge's numbers and icon may have come.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// The widest the badge gets, and its distance from the pointer.
const BADGE_W: f32 = 320.;
const BADGE_GAP: f32 = 18.;

pub enum Picked {
    /// The user clicked a window of this process.
    Process(u32),
    /// The user changed their mind (Esc, the right button) or left it alone; HyperTask comes back to the front.
    Nothing,
    /// The user went to another program: HyperTask is shown again where it was, behind it.
    Left,
}

/// A question to the thread that looks windows up.
struct Ask {
    at: (i32, i32),
    /// The click: its answer is the choice.
    click: bool,
}

pub struct Picker {
    owner: WeakEntity<TaskManager>,
    look: Look,
    overlays: Vec<WindowHandle<Overlay>>,
    /// The main window is out of the way while this lives: it must not cover the window looked for.
    cloak: Option<Cloak>,
    asks: mpsc::Sender<Ask>,
    /// Where the pointer is, in physical pixels of the screen; `None` until it is first seen.
    pointer: Option<(i32, i32)>,
    moved: Instant,
    found: Option<Found>,
    badge: Option<Badge>,
    /// The end was announced once.
    over: bool,
}

/// What the badge says. It is put together here and not while an overlay is drawn: GPUI takes an entity read in a frame
/// to live in that frame's window, and what the main window's page sent its window next would go to the overlay.
struct Badge {
    title: String,
    detail: String,
    icon: Option<Arc<RenderImage>>,
}

impl EventEmitter<Picked> for Picker {}

impl Picker {
    /// `main` is the main window's handle. The windows open one after the other, right after this returns.
    pub fn new(owner: WeakEntity<TaskManager>, main: isize, look: Look, cx: &mut Context<Self>) -> Self {
        // Nothing asked here waits for another program, but the rule is that the window's thread asks the system
        // nothing: one thread answers for as long as the picker lives, and ends when `asks` is dropped with it.
        let (asks, questions) = mpsc::channel::<Ask>();
        let (answer, mut answers) = fmpsc::unbounded();
        drop(crate::blocking::run("hypertask-pick", move || {
            while let Ok(mut ask) = questions.recv() {
                // only the newest place matters, but a click is never skipped
                while !ask.click && let Ok(newer) = questions.try_recv() {
                    ask = newer;
                }
                if answer.unbounded_send((window_at(ask.at), ask.click)).is_err() {
                    break;
                }
            }
        }));
        cx.spawn(async move |this, cx| {
            while let Some((found, click)) = answers.next().await {
                if this.update(cx, |this, cx| this.answered(found, click, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let alive = this.update(cx, |this, cx| {
                    if this.moved.elapsed() > PATIENCE {
                        this.end(Picked::Nothing, cx);
                    } else if let Some(at) = this.pointer {
                        this.ask(at, false);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| Self::open_overlays(this, main, cx).await).detach();
        cx.on_release(|this, cx| {
            for overlay in this.overlays.drain(..) {
                let _ = overlay.update(cx, |_, window, _| window.remove_window());
            }
        })
        .detach();
        Self {
            owner,
            look,
            overlays: Vec::new(),
            cloak: None,
            asks,
            pointer: None,
            moved: Instant::now(),
            found: None,
            badge: None,
            over: false,
        }
    }

    /// One window over each monitor: a single one over all of them would have one scale for monitors that differ.
    async fn open_overlays(this: WeakEntity<Self>, main: isize, cx: &mut AsyncApp) {
        let displays = cx.update(|cx| cx.displays());
        for display in displays {
            let options = WindowOptions {
                // without a frame: an ordinary window has an edge to resize by that would lie on the next monitor
                window_bounds: Some(WindowBounds::Fullscreen(display.bounds())),
                display_id: Some(display.id()),
                titlebar: None,
                // `Overlay::new` shows it
                show: false,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                // the frame follows the pointer just as well on the monitors whose window has no focus
                inactive_frame_interval: None,
                ..Default::default()
            };
            let picker = this.clone();
            let opening = cx.update(|cx| cx.open_window(options, move |window, cx| cx.new(|cx| Overlay::new(picker, window, cx))));
            match opening.await {
                Ok(overlay) => {
                    let kept = this.update(cx, |this, _| {
                        this.overlays.push(overlay);
                        // once there is something that takes a click and Esc, not before
                        this.cloak.get_or_insert_with(|| Cloak::new(main));
                    });
                    if kept.is_err() {
                        // it ended while this one was opening
                        let _ = overlay.update(cx, |_, window, _| window.remove_window());
                        return;
                    }
                }
                Err(e) => log::warn!("could not open a window to pick with: {e:#}"),
            }
        }
        let _ = this.update(cx, |this, cx| {
            if this.overlays.is_empty() {
                this.end(Picked::Nothing, cx);
            }
        });
    }

    /// Brings the main window back into sight, before the picker goes.
    pub fn uncover(&mut self) {
        self.cloak = None;
    }

    fn end(&mut self, how: Picked, cx: &mut Context<Self>) {
        if !self.over {
            self.over = true;
            cx.emit(how);
        }
    }

    fn ask(&self, at: (i32, i32), click: bool) {
        let _ = self.asks.send(Ask { at, click });
    }

    fn pointer_at(&mut self, at: (i32, i32), cx: &mut Context<Self>) {
        self.pointer = Some(at);
        self.moved = Instant::now();
        self.ask(at, false);
        cx.notify();
    }

    fn answered(&mut self, found: Option<Found>, click: bool, cx: &mut Context<Self>) {
        if click && let Some(found) = found {
            self.end(Picked::Process(found.pid), cx);
        }
        self.found = found;
        self.badge = found.map(|f| self.badge_for(f.pid, cx));
        cx.notify();
    }

    fn badge_for(&self, pid: u32, cx: &mut Context<Self>) -> Badge {
        let snap = self.owner.upgrade().and_then(|o| o.read(cx).latest());
        let Some((snap, proc)) = snap.as_ref().and_then(|s| Some((s, s.procs.iter().find(|p| p.pid == pid)?))) else {
            // it started after the last look at the system, a second ago at most
            return Badge { title: text::pid_label(pid), detail: String::new(), icon: None };
        };
        let exe = proc.exe.clone().unwrap_or_else(|| crate::icons::GENERIC_EXE.clone());
        let icon = self.owner.update(cx, |o, cx| o.program_icon(&exe, cx)).ok().flatten();
        Badge { title: badge_title(proc, snap), detail: badge_detail(proc), icon }
    }

    /// The keyboard left one of the windows. It may have gone to the one on the next monitor, so what counts is
    /// whether any of them has it a moment later.
    fn focus_moved(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(60)).await;
            let _ = this.update(cx, |this, cx| {
                let active = cx.active_window();
                if !this.overlays.iter().any(|o| active.is_some_and(|a| a.window_id() == o.window_id())) {
                    this.end(Picked::Left, cx);
                }
            });
        })
        .detach();
    }
}

/// The window over one monitor.
struct Overlay {
    picker: WeakEntity<Picker>,
    focus: FocusHandle,
    /// Where its corner is on the screen, in physical pixels.
    origin: (i32, i32),
    /// The left button went down here. Let go here without that, it is the end of a double click on the crosshair.
    pressed: bool,
    _subs: Vec<Subscription>,
}

impl Overlay {
    fn new(picker: WeakEntity<Picker>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Shown only now, with the taskbar told that this is no full-screen program: it would step back behind the
        // other windows for one, and could not be picked. The keyboard ends up in the last of the windows, and Esc is
        // heard in any of them.
        keep_taskbar(hwnd_of(window));
        window.activate_window();
        let mut subs = vec![
            cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                this.origin = content_origin(hwnd_of(window));
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.tell(cx, |p, cx| p.focus_moved(cx));
                }
            }),
        ];
        if let Some(picker) = picker.upgrade() {
            subs.push(cx.observe(&picker, |_, _, cx| cx.notify()));
        }
        // Alt+F4 closes only this one: the others must not stay
        let closed = picker.clone();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = closed.update(cx, |p, cx| p.end(Picked::Nothing, cx));
            false
        });
        Self { picker, focus, origin: content_origin(hwnd_of(window)), pressed: false, _subs: subs }
    }

    fn tell(&self, cx: &mut Context<Self>, what: impl FnOnce(&mut Picker, &mut Context<Picker>)) {
        let _ = self.picker.update(cx, what);
    }

    /// A place in this window, in physical pixels of the screen.
    fn on_screen(&self, at: Point<Pixels>, window: &Window) -> (i32, i32) {
        let scale = window.scale_factor();
        let to = |v: Pixels, origin: i32| origin + (f32::from(v) * scale).floor() as i32;
        (to(at.x, self.origin.0), to(at.y, self.origin.1))
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // as the kit's own root does for the main window: rustyfiles' font and text size
        window.set_rem_size(cx.theme().font_size);
        let size = window.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let scale = window.scale_factor();
        let local = |(x, y): (i32, i32)| ((x - self.origin.0) as f32 / scale, (y - self.origin.1) as f32 / scale);
        let mut frame = None;
        let mut badge = None;
        if let Some(picker) = self.picker.upgrade() {
            let p = picker.read(cx);
            frame = p.found.map(|found| render_frame(found.frame, local, (w, h), &p.look));
            let at = p.pointer.map(local).filter(|(x, y)| (0. ..w).contains(x) && (0. ..h).contains(y));
            badge = p.badge.as_ref().zip(at).map(|(badge, at)| render_badge(badge, at, (w, h), &p.look));
        }
        div()
            .id("pick")
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .cursor(CursorStyle::Crosshair)
            .font_family(cx.theme().font_family.clone())
            .font_features(text::tabular_digits())
            .text_sm()
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                let at = this.on_screen(e.position, window);
                this.tell(cx, |p, cx| p.pointer_at(at, cx));
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.pressed = true))
            // On the button's way up, not down: the window goes with it, and the rest of the click would land in the
            // program underneath, where a right button let go opens a menu.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, window, cx| {
                    if std::mem::take(&mut this.pressed) {
                        let at = this.on_screen(e.position, window);
                        this.tell(cx, |p, _| p.ask(at, true));
                    }
                }),
            )
            .on_mouse_up(MouseButton::Right, cx.listener(|this, _, _, cx| this.tell(cx, |p, cx| p.end(Picked::Nothing, cx))))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    this.tell(cx, |p, cx| p.end(Picked::Nothing, cx));
                }
            }))
            .children(frame)
            .children(badge)
    }
}

/// The frame lies just inside the window's edge, so it is seen on a maximized window too.
fn render_frame(area: Area, local: impl Fn((i32, i32)) -> (f32, f32), (w, h): (f32, f32), look: &Look) -> AnyElement {
    let (left, top) = local((area.left, area.top));
    let (right, bottom) = local((area.right, area.bottom));
    // Windows 11 rounds a window's corners, but not those of one that fills the monitor's width or height
    let fills = (left <= 0. && right >= w) || (top <= 0. && bottom >= h);
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(right - left))
        .h(px(bottom - top))
        .border_2()
        .border_color(look.palette.accent)
        .when(!fills, |el| el.rounded(px(8.)))
        .into_any_element()
}

fn render_badge(badge: &Badge, (x, y): (f32, f32), (w, h): (f32, f32), look: &Look) -> AnyElement {
    let p = look.palette;
    let (right, below) = (x + BADGE_GAP + BADGE_W <= w, y + BADGE_GAP + 64. <= h);
    h_flex()
        .absolute()
        .map(|el| if right { el.left(px(x + BADGE_GAP)) } else { el.right(px(w - x + BADGE_GAP)) })
        .map(|el| if below { el.top(px(y + BADGE_GAP)) } else { el.bottom(px(h - y + BADGE_GAP)) })
        .max_w(px(BADGE_W))
        .gap_2p5()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(Hsla { a: 1., ..p.card_bg })
        .border_1()
        .border_color(p.border)
        .shadow_md()
        .text_color(p.text)
        .child(match &badge.icon {
            Some(icon) => img(icon.clone()).size(px(24.)).flex_none().into_any_element(),
            None => div().size(px(24.)).flex_none().rounded_sm().bg(p.tile_bg).into_any_element(),
        })
        .child(
            v_flex()
                .min_w_0()
                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(badge.title.clone()))
                .when(!badge.detail.is_empty(), |el| {
                    el.child(div().truncate().text_xs().text_color(p.text_secondary).child(badge.detail.clone()))
                }),
        )
        .into_any_element()
}

/// The program's own name, as the list has it, and after it the shell a terminal window is running.
fn badge_title(p: &ProcInfo, snap: &Snapshot) -> String {
    let name = p.description.as_deref().unwrap_or(&p.name);
    match shell_in(p, &snap.procs) {
        Some(shell) => format!("{name} › {shell}"),
        None => name.to_string(),
    }
}

fn badge_detail(p: &ProcInfo) -> String {
    [
        text::pid_label(p.pid),
        format!("{} {}", text::card_cpu(), format::percent(p.cpu)),
        format::bytes(p.memory),
    ]
    .join("  ·  ")
}

/// What runs in a Windows Terminal window: its tabs' shells are its children, each beside an OpenConsole. With more
/// than one tab there is no telling which is in front, so nothing is said. (An old console window needs none of this:
/// Windows gives the shell itself as its owner.)
fn shell_in<'a>(p: &ProcInfo, procs: &'a [ProcInfo]) -> Option<&'a str> {
    if !p.name.eq_ignore_ascii_case("WindowsTerminal.exe") {
        return None;
    }
    let mut shells = procs.iter().filter(|c| c.parent == Some(p.pid) && !c.name.eq_ignore_ascii_case("OpenConsole.exe"));
    shells.next().filter(|_| shells.next().is_none()).map(|c| c.name.as_str())
}

/// The latest snapshot's process with this PID, which is all Windows says of a window's owner.
pub fn process_with(snap: &Arc<Snapshot>, pid: u32) -> Option<crate::snapshot::ProcKey> {
    snap.procs.iter().find(|p| p.pid == pid).map(ProcInfo::key)
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::shell_in;
    use crate::snapshot::ProcInfo;

    fn proc(pid: u32, parent: u32, name: &str) -> ProcInfo {
        ProcInfo {
            pid,
            parent: Some(parent),
            name: name.into(),
            exe: None,
            description: None,
            efficiency: false,
            has_window: false,
            windows_component: false,
            start_time: pid as u64,
            cpu: 0.0,
            memory: 0,
            io_bps: 0,
            gpu: 0.0,
            net_bps: None,
            io_read_bps: 0,
            io_write_bps: 0,
            handles: 0,
            page_faults: 0,
            private_bytes: 0,
            pagefile_bytes: 0,
            threads: 1,
            base_priority: 8,
            leak: None,
        }
    }

    #[test]
    fn a_terminal_with_one_tab_names_its_shell() {
        let terminal = proc(10, 1, "WindowsTerminal.exe");
        let mut all = vec![terminal.clone(), proc(11, 10, "OpenConsole.exe"), proc(12, 10, "pwsh.exe"), proc(13, 12, "git.exe")];
        assert_eq!(shell_in(&terminal, &all), Some("pwsh.exe"));
        all.push(proc(14, 10, "cmd.exe"));
        assert_eq!(shell_in(&terminal, &all), None, "two tabs: which one is in front is not known");
        assert_eq!(shell_in(&proc(12, 10, "pwsh.exe"), &all), None, "only a terminal has a shell in it");
    }
}

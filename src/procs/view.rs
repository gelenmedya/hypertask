//! The «Процессы» tab: search, view mode, actions and the table.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::anim::Busy;
use super::columns::{Col, ColumnSet};
use super::model::{RowKey, Sort, ViewMode, batch_targets};
use super::table::{Cause, ProcTable, follow_cursor, sync_selection};
use super::trend::Metric;
use crate::empty::{self, Body, Facts};
use crate::icons::IconCache;
use crate::inspector::details::DetailCache;
use crate::inspector::model::{self as card, Content, Describe, Lazy};
use crate::inspector::view::{self as card_view, Panel};
use crate::inspector::{self, Drawer};
use crate::keys::{self, Back, Layers, Step};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::snapshot::{ProcKey, Snapshot};
use crate::text;
use crate::win::process::{
    KillError, KillReport, Priority, is_explorer_exe, set_efficiency_all, set_priority_all, terminate_all,
};
use crate::win::wait_chain::{self, Failure, Report};

crate::actions!(
    hypertask,
    [
        EndTask, EndTree, RestartExplorer, OpenLocation, Efficiency, SearchOnline, Properties, SelectAll, ExtendUp,
        ExtendDown, PriorityIdle, PriorityBelowNormal, PriorityNormal, PriorityAboveNormal, PriorityHigh,
        OpenInspector, CopyName, CopyDetails, RuleEfficiency, FileLockers,
    ]
);

const CONTEXT: &str = "Processes";
/// The table's header: tall enough for a load column's total above its name.
const HEADER_H: Pixels = px(44.);
/// The longest wait between two frames of the rows' movement.
const FRAME: std::time::Duration = std::time::Duration::from_micros(16_667);
/// Delete ends the selected process, but never while a text field has the keyboard: there it deletes a letter. (A
/// field's own Delete binding is deeper and would take the key first; this makes sure of it.)
pub const DELETE_CONTEXT: &str = "Processes && !Input";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("delete", EndTask, Some(DELETE_CONTEXT)),
        // the same rule as Delete: in the search box these keys belong to the text
        KeyBinding::new("ctrl-a", SelectAll, Some(DELETE_CONTEXT)),
        KeyBinding::new("shift-up", ExtendUp, Some(DELETE_CONTEXT)),
        KeyBinding::new("shift-down", ExtendDown, Some(DELETE_CONTEXT)),
        // the inspector opens on Enter; Ctrl+C copies the name, Ctrl+Shift+C everything the inspector says
        KeyBinding::new("enter", OpenInspector, Some(DELETE_CONTEXT)),
        KeyBinding::new("ctrl-c", CopyName, Some(DELETE_CONTEXT)),
        KeyBinding::new("ctrl-shift-c", CopyDetails, Some(DELETE_CONTEXT)),
        KeyBinding::new("escape", Back, Some(CONTEXT)),
    ]);
}

/// The view mode, sort or columns changed: the window keeps them for the next start.
pub struct ViewChanged {
    pub mode: ViewMode,
    pub sort: Sort,
    pub columns: ColumnSet,
}

impl EventEmitter<ViewChanged> for ProcessesView {}

/// The inspector was opened or closed, or its width changed: the window keeps them for the next start.
pub struct InspectorChanged {
    pub open: bool,
    pub width: f32,
}

impl EventEmitter<InspectorChanged> for ProcessesView {}

/// A device on the inspector's "This PC" card was clicked: its panel on the Performance page.
pub struct OpenDevice(pub crate::app::Device);

impl EventEmitter<OpenDevice> for ProcessesView {}
impl EventEmitter<crate::search::Requested> for ProcessesView {}

/// The toolbar's "Freeze all" was pressed: the window stops the numbers and the rows (true) or lets them go (false).
pub struct FreezeAll(pub bool);

impl EventEmitter<FreezeAll> for ProcessesView {}

/// What is being dragged while the inspector's edge is: nothing is shown for it, the width follows the pointer.
#[derive(Clone)]
struct EdgeDrag;

impl Render for EdgeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub(crate) fn priority_action(p: Priority) -> Box<dyn Action> {
    match p {
        Priority::Idle => Box::new(PriorityIdle),
        Priority::BelowNormal => Box::new(PriorityBelowNormal),
        Priority::Normal => Box::new(PriorityNormal),
        Priority::AboveNormal => Box::new(PriorityAboveNormal),
        Priority::High => Box::new(PriorityHigh),
    }
}

/// A process's name for a message, or its PID when the snapshot no longer lists it.
fn name_of(snap: Option<&Snapshot>, k: &ProcKey) -> String {
    snap.and_then(|s| s.procs.iter().find(|p| p.key() == *k))
        .map(|p| p.name.clone())
        .unwrap_or_else(|| text::pid_label(k.pid))
}

/// The drawer owns just its last requested result. Dropping the task prevents a late answer reaching a new card.
pub(crate) struct Analysis {
    pub key: ProcKey,
    pub answer: Option<Result<Report, Failure>>,
    task: Task<()>,
}

/// A synchronous Windows call can outlive the timeout. Keep its slot occupied until the worker actually exits (54).
async fn wait_read<T: Send + 'static>(
    work: impl FnOnce(Instant) -> Result<T, Failure> + Send + 'static,
    timer: impl Future<Output = ()>,
) -> Result<T, Failure> {
    use futures::future::{Either, select};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static WORKERS: AtomicUsize = AtomicUsize::new(0);
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            WORKERS.fetch_sub(1, Ordering::Relaxed);
        }
    }
    WORKERS.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 2).then_some(n + 1))
        .map_err(|_| Failure::Timeout)?;
    let slot = Slot;
    let deadline = Instant::now() + crate::inspector::details::PATIENCE;
    let job = crate::blocking::run("hypertask-wait-chain", move || {
        let _slot = slot;
        work(deadline)
    });
    match select(Box::pin(job), Box::pin(timer)).await {
        Either::Left((answer, _)) => answer.unwrap_or(Err(Failure::Unavailable)),
        Either::Right(_) => Err(Failure::Timeout),
    }
}

#[::core::prelude::v1::test]
fn timed_out_wait_chain_reads_still_count_towards_the_worker_limit() {
    use futures::executor::block_on;
    use std::future::{pending, ready};
    use std::sync::mpsc;

    let mut releases = Vec::new();
    for _ in 0..2 {
        let (tx, rx) = mpsc::channel::<()>();
        releases.push(tx);
        let answer = block_on(wait_read(move |_| {
            let _ = rx.recv();
            Ok(())
        }, ready(())));
        assert_eq!(answer, Err(Failure::Timeout));
    }
    // Neither worker has returned. A third request must be refused even though its timer never fires.
    assert_eq!(block_on(wait_read(|_| Ok(()), pending())), Err(Failure::Timeout));
    drop(releases);
}

pub struct ProcessesView {
    table: Entity<TableState<ProcTable>>,
    search: Entity<InputState>,
    focus: FocusHandle,
    elevated: bool,
    look: Option<Look>,
    /// The view switch's capsule, sliding to the chosen view and taking its width (inalterm's selection pill). The
    /// buttons' places are measured as they are drawn and read on the next frame.
    seg: Segment,
    /// "Freeze all" is on, as the window last said (the window owns the pause; this only draws the button).
    frozen_all: bool,
    /// The mode, sort and columns last announced with `ViewChanged`.
    announced: (ViewMode, Sort, ColumnSet),
    /// A frame for the movement of the rows is waiting on a timer; one is enough.
    frame_armed: bool,
    /// The inspector: how far it is open and how wide, what it has read about processes, and what the machine is.
    drawer: Drawer,
    details: DetailCache,
    analysis: Option<Box<Analysis>>,
    hardware: Option<Arc<crate::win::hwinfo::Hardware>>,
    /// The paths of the inspector's CPU and memory curves, kept between frames.
    curve_caches: [crate::chart::sparkline::PathCache; 2],
    /// The open state and width last announced with `InspectorChanged`.
    announced_drawer: (bool, f32),
    /// A copy of the inspector's text waits for this process's details to be read.
    copy_pending: Option<ProcKey>,
    /// When the view was made: the first snapshot is waited for from then.
    born: Instant,
    /// A redraw for the skeleton's or the stall's moment is waiting on a timer.
    check_armed: bool,
    /// The remembered per-app rules, for the context menu's checkmarks; the collector applies them.
    rules: Vec<crate::rules::Rule>,
    /// Set when the rules file could not be read as rules at start; no rule is then saved over it.
    rules_broken: Option<String>,
    skip_end_confirm: bool,
    _subs: Vec<Subscription>,
}

impl ProcessesView {
    pub fn new(
        elevated: bool,
        view: (ViewMode, Sort),
        columns: ColumnSet,
        inspector: (bool, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (icons, mut icon_rx) = IconCache::new();
        let table = cx.new(|cx| {
            let mut delegate = ProcTable::new(icons);
            // the view of the last run
            (delegate.view.mode, delegate.view.sort) = view;
            // a sort by a column that is not shown goes back to the name
            delegate.set_columns(columns);
            TableState::new(delegate, window, cx)
                .sortable(true)
                // a click on a header must not paint its whole column as selected
                .col_selectable(false)
                // Ctrl and Shift clicks build a set of rows, which the delegate keeps (`ProcTable::selection`)
                .select_on_modifier_click(false)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(text::search_placeholder()));

        let subs = vec![
            cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let filter = input.read(cx).value().trim().to_lowercase();
                    this.update_table(cx, move |d| d.view.filter = filter);
                }
            }),
            cx.subscribe(&table, |_, table, ev: &TableEvent, cx| match ev {
                // Sorting or picking columns rebuilds the headers from the delegate (31).
                TableEvent::ColumnWidthsChanged(widths) => table.update(cx, |t, cx| {
                    t.delegate_mut().columns.resized(widths.iter().copied().map(f32::from));
                    cx.notify();
                }),
                // The table moved its own selected row: a click, or an arrow key. Following the selection's cursor
                // (`sync_selection`, after a refresh) says the same thing and must not collapse a set of rows.
                TableEvent::SelectRow(ix) => table.update(cx, |t, _| {
                    let d = t.delegate_mut();
                    if let Some(key) = d.rows.get(*ix).map(|r| r.key.clone())
                        && d.selection.cursor() != Some(&key)
                    {
                        d.selection.select_only(&key);
                    }
                }),
                // A right-clicked row becomes the selection, so the menu acts on what it shows; one inside a set
                // of rows leaves the set, and the menu acts on all of it.
                TableEvent::RightClickedRow(Some(ix)) => table.update(cx, |t, cx| {
                    let d = t.delegate();
                    let in_set = d.selection.is_multi() && d.rows.get(*ix).is_some_and(|r| d.selection.contains(&r.key));
                    if !in_set && t.selected_row() != Some(*ix) {
                        t.set_selected_row(*ix, cx);
                        // selecting a row forgets which one was right-clicked, and the menu, built after this, is
                        // empty without it: the first right click only selected the row
                        t.set_right_clicked_row(Some(*ix), cx);
                    }
                }),
                TableEvent::DoubleClickedRow(ix) => table.update(cx, |t, cx| {
                    if let Some(row) = t.delegate().rows.get(*ix).filter(|r| r.expandable) {
                        let key = row.key.clone();
                        t.delegate_mut().toggle(&key);
                        sync_selection(t, cx);
                        cx.notify();
                    }
                }),
                TableEvent::ClearSelection => {
                    table.update(cx, |t, _| t.delegate_mut().selection.clear())
                }
                _ => {}
            }),
            // The table has no event for a click on a header, so the sort is looked at whenever it changes.
            cx.observe(&table, |this, table, cx| {
                let d = table.read(cx).delegate();
                let now = (d.view.mode, d.view.sort, d.columns.clone());
                if now != this.announced {
                    cx.emit(ViewChanged { mode: now.0, sort: now.1, columns: now.2.clone() });
                    this.announced = now;
                }
                if let Some(a) = &this.analysis
                    && table.read(cx).delegate().selected_row().map(|row| &row.key) != Some(&RowKey::Proc(a.key))
                {
                    this.analysis = None;
                    cx.notify();
                }
            }),
        ];

        cx.spawn(async move |this, cx| {
            while let Some((path, icon)) = icon_rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    this.table.update(cx, |t, cx| {
                        t.delegate_mut().icons.insert(path, icon);
                        cx.notify();
                    })
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let announced = {
            let d = table.read(cx).delegate();
            (d.view.mode, d.view.sort, d.columns.clone())
        };
        let drawer = Drawer::new(inspector.0, inspector.1);
        Self {
            table,
            search,
            focus: cx.focus_handle(),
            elevated,
            look: None,
            seg: Segment::default(),
            skip_end_confirm: false,
            frozen_all: false,
            announced,
            frame_armed: false,
            drawer: drawer.clone(),
            details: DetailCache::default(),
            analysis: None,
            hardware: None,
            curve_caches: Default::default(),
            announced_drawer: (drawer.open, drawer.width),
            copy_pending: None,
            born: Instant::now(),
            check_armed: false,
            // A window reopened from the tray must keep edits made since the initial load (48).
            rules: crate::rules::saved().unwrap_or_else(crate::rules::loaded),
            rules_broken: crate::rules::broken().map(str::to_owned),
            _subs: subs,
        }
    }

    /// The search box emptied, for the "no match" page's button.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        // setting the text from the code sends no change event, so the table is told here
        self.update_table(cx, |d| d.view.filter.clear());
        self.focus_search(window, cx);
    }

    /// The keyboard goes to the table, so the arrows, Delete and Esc act on it.
    pub fn focus_table(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.table.focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Ctrl+F and "/": the search box takes the keyboard.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Escape: one layer off, the innermost first (the search text, the search box's hold on the keyboard, the
    /// selection).
    fn back(&mut self, _: &Back, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.search.read(cx);
        let layers = Layers {
            search_text: !search.value().is_empty(),
            search_focused: search.focus_handle(cx).is_focused(window),
            selection: self.table.read(cx).delegate().selection.cursor().is_some(),
            panel_open: self.drawer.open,
        };
        match keys::escape_step(layers) {
            Step::ClearSearch => {
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                // setting the text from the code sends no change event, so the table is told here
                self.update_table(cx, |d| d.view.filter.clear());
            }
            Step::LeaveSearch => self.focus_table(window, cx),
            Step::ClearSelection => self.table.update(cx, |t, cx| {
                t.delegate_mut().selection.clear();
                t.clear_selection(cx);
            }),
            Step::ClosePanel => self.set_inspector(false, window, cx),
            Step::Nothing => {}
        }
    }

    /// The command palette chose a process: it is selected in the list, with the search cleared and its group opened.
    /// False when it has ended since.
    pub fn reveal_process(&mut self, key: ProcKey, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = self.table.update(cx, |t, cx| {
            let found = t.delegate_mut().reveal(key);
            if found {
                follow_cursor(t, cx);
                if let Some(ix) = t.selected_row() {
                    t.scroll_to_row(ix, cx);
                }
            }
            cx.notify();
            found
        });
        // Setting the text sends no change event. If the process ended, reveal kept the filter, so keep it visible.
        if self.table.read(cx).delegate().view.filter.is_empty() {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.focus_table(window, cx);
        cx.notify();
        found
    }

    /// What the machine is, for the inspector's "This PC" card.
    pub fn set_hardware(&mut self, hardware: Arc<crate::win::hwinfo::Hardware>, cx: &mut Context<Self>) {
        self.hardware = Some(hardware);
        cx.notify();
    }

    /// Opens or closes the inspector. The keyboard stays with the table.
    pub fn set_inspector(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !open {
            self.analysis = None;
        }
        if self.drawer.open != open {
            let animate = self.table.read(cx).delegate().anim.animate();
            self.drawer.set_open(open, Instant::now(), animate);
            self.announce_drawer(cx);
        }
        self.focus_table(window, cx);
        cx.notify();
    }

    fn open_inspector(&mut self, _: &OpenInspector, window: &mut Window, cx: &mut Context<Self>) {
        self.set_inspector(true, window, cx);
    }

    /// The drawer's edge was dragged, or double-clicked.
    fn set_inspector_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if self.drawer.width != width {
            self.drawer.width = width;
            self.announce_drawer(cx);
            cx.notify();
        }
    }

    fn announce_drawer(&mut self, cx: &mut Context<Self>) {
        let now = (self.drawer.open, self.drawer.width);
        if now != self.announced_drawer {
            self.announced_drawer = now;
            cx.emit(InspectorChanged { open: now.0, width: now.1 });
        }
    }

    /// A device on the "This PC" card: its panel on the Performance page.
    pub(crate) fn open_device(&mut self, device: crate::app::Device, cx: &mut Context<Self>) {
        cx.emit(OpenDevice(device));
    }

    /// The card for the selection, from the table as it stands. Details a process has not yet been asked for are
    /// asked for here, once, on a thread of their own: the card shows "Reading…" until they come.
    fn card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Content {
        let content = {
            let d = self.table.read(cx).delegate();
            let rows: Vec<&super::model::Row> = d.rows.iter().filter(|r| d.selection.contains(&r.key)).collect();
            let details = &self.details;
            card::describe(&Describe {
                snap: d.snap.as_deref(),
                rows: &rows,
                hardware: self.hardware.as_deref(),
                details: &|k| details.get(&k),
            })
        };
        if let Content::Process(p) = &content
            && matches!(p.details, Lazy::Loading)
            && self.details.should_start(p.key, Instant::now())
        {
            let key = p.key;
            let job = crate::blocking::run("hypertask-details", move || crate::win::process::read_details(key).ok());
            cx.spawn_in(window, async move |this, cx| {
                // a thread that could not start answers nothing: the details stay "not available"
                let answer = job.await.flatten();
                let _ = this.update_in(cx, |this, window, cx| {
                    this.details.finished(key, answer);
                    // a copy that was waiting for these details
                    if this.copy_pending == Some(key) {
                        this.copy_pending = None;
                        // only while it is still the selected one: a copy must not land after the user moved on
                        if this.table.read(cx).delegate().selection.cursor() == Some(&RowKey::Proc(key)) {
                            this.copy_details(window, cx);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        content
    }

    pub(crate) fn analyze_wait(&mut self, key: ProcKey, cx: &mut Context<Self>) {
        let table = self.table.read(cx).delegate();
        if !self.drawer.open || table.selected_row().map(|r| &r.key) != Some(&RowKey::Proc(key)) {
            return;
        }
        let Some(snapshot) = table.snap.as_ref() else { return };
        let known: Vec<_> = snapshot.procs.iter().map(|p| p.key()).collect();
        let task = cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(crate::inspector::details::PATIENCE);
            let answer = wait_read(move |deadline| wait_chain::analyze(key, &known, deadline), timer).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(a) = this.analysis.as_mut().filter(|a| a.key == key) {
                    a.answer = Some(answer);
                    cx.notify();
                }
            });
        });
        self.analysis = Some(Box::new(Analysis { key, answer: None, task }));
        cx.notify();
    }

    /// Check Windows as well as the table. A frozen snapshot may still contain a blocker that exited (54).
    pub(crate) fn show_blocker(&mut self, subject: ProcKey, key: ProcKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = self.analysis.as_mut().filter(|a| a.key == subject) else { return };
        a.task = cx.spawn_in(window, async move |this, cx| {
            let timer = cx.background_executor().timer(crate::inspector::details::PATIENCE);
            let result = wait_read(move |_| wait_chain::verify(key), timer).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.table.read(cx).delegate().selected_row().map(|r| &r.key) != Some(&RowKey::Proc(subject)) {
                    return;
                }
                if let Err(e) = result {
                    window.push_notification(Notification::info(text::wait_error(e)), cx);
                } else if !this.reveal_process(key, window, cx) {
                    window.push_notification(Notification::info(text::gone_from_list(&text::pid_label(key.pid))), cx);
                }
            });
        });
    }

    /// Ctrl+C: the name of the selected row, or the names of the selected rows.
    fn copy_name(&mut self, _: &CopyName, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.card(window, cx);
        if let Some(names) = card::copy_name(&content) {
            cx.write_to_clipboard(ClipboardItem::new_string(names));
            window.push_notification(Notification::success(text::copied()), cx);
        }
    }

    /// Ctrl+Shift+C and the Copy button: everything the inspector says about the selection. A process whose command
    /// line and owner are still being read is copied when they arrive, not with "Reading…" in place of them.
    pub(crate) fn copy_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.card(window, cx);
        if let Content::Process(p) = &content
            && matches!(p.details, Lazy::Loading)
        {
            self.copy_pending = Some(p.key);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(card::copy_text(&content)));
        window.push_notification(Notification::success(text::copied()), cx);
    }


    pub fn set_look(&mut self, look: &Look, cx: &mut Context<Self>) {
        self.look = Some(*look);
        let (palette, metrics) = (look.palette, look.metrics);
        self.table.update(cx, |t, cx| {
            t.delegate_mut().palette = palette;
            t.delegate_mut().metrics = metrics;
            cx.notify();
        });
        cx.notify();
    }

    pub fn apply(&mut self, snap: Arc<Snapshot>, cx: &mut Context<Self>) {
        let rules = self.rules.clone();
        self.update_table_as(Cause::Snapshot, cx, move |d| {
            d.set_snapshot(snap);
            d.rules = rules;
        });
    }

    /// Rustyfiles' Animations setting: without it the rows jump to their places.
    /// The window's "Freeze all" state, for the button.
    pub fn set_frozen_all(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.frozen_all != on {
            self.frozen_all = on;
            cx.notify();
        }
    }

    /// "Freeze order": the rows keep their places while their numbers go on changing; pressed again, the next refresh
    /// sorts them (sliding) as usual.
    fn toggle_order_frozen(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            let d = t.delegate_mut();
            d.order_frozen = !d.order_frozen;
            cx.notify();
        });
        cx.notify();
    }

    pub fn set_motion(&mut self, on: bool, cx: &mut Context<Self>) {
        self.seg.animate = on;
        self.table.update(cx, |t, _| {
            if t.delegate().anim.animate() != on {
                t.delegate_mut().anim.set_animate(on);
            }
        });
    }

    /// The rows keep their ranks while the pointer is busy on them (the status bar says so).
    pub fn sorting_held(&self, cx: &App) -> bool {
        self.table.read(cx).delegate().held
    }

    /// The Now strip's tile asked for this sort. The header's arrow is part of the table's own columns, so they are
    /// read again.
    pub fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.update_table_as(Cause::Sort, cx, move |d| d.sort_from_tile(sort));
        self.table.update(cx, |t, cx| t.refresh(cx));
    }

    /// The table's copy of the rules (its menu's checkmarks), after the view's own list changed.
    fn sync_rules(&mut self, cx: &mut Context<Self>) {
        let rules = self.rules.clone();
        self.table.update(cx, |t, cx| {
            t.delegate_mut().rules = rules;
            cx.notify();
        });
    }

    fn update_table(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut ProcTable)) {
        self.update_table_as(Cause::Reset, cx, change);
    }

    fn update_table_as(&mut self, cause: Cause, cx: &mut Context<Self>, change: impl FnOnce(&mut ProcTable)) {
        self.table.update(cx, |t, cx| {
            change(t.delegate_mut());
            t.delegate_mut().refresh(cause);
            sync_selection(t, cx);
            cx.notify();
        });
        cx.notify();
    }

    /// The column picker: a column shown or hidden. The table reads its columns again, and the choice is kept.
    fn toggle_column(&mut self, c: Col, cx: &mut Context<Self>) {
        self.change_columns(cx, |set| set.toggled(c));
    }

    fn reset_columns(&mut self, cx: &mut Context<Self>) {
        self.change_columns(cx, |_| ColumnSet::default());
    }

    fn change_columns(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&ColumnSet) -> ColumnSet) {
        self.table.update(cx, |t, cx| {
            let next = f(&t.delegate().columns);
            t.delegate_mut().set_columns(next);
            t.refresh(cx);
            sync_selection(t, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn set_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.update_table(cx, move |d| d.view.mode = mode);
    }

    /// Ctrl+A.
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().select_all();
            follow_cursor(t, cx);
        });
    }

    /// Shift+Up and Shift+Down: the selected range grows or shrinks by a row.
    fn extend(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().extend(delta);
            follow_cursor(t, cx);
        });
    }

    /// What the batch bar and the buttons act on: the snapshot, the selected rows' keys in the order shown, and the
    /// row's name when there is only one.
    fn picked(&self, cx: &App) -> Option<(Arc<Snapshot>, Vec<RowKey>, String)> {
        let d = self.table.read(cx).delegate();
        let keys: Vec<RowKey> = d.selection.members(d.rows.iter().map(|r| &r.key)).cloned().collect();
        if keys.is_empty() {
            return None;
        }
        let name = d.selected_row().map(|r| r.name.clone()).unwrap_or_default();
        Some((d.snap.clone()?, keys, name))
    }

    fn end_task(&mut self, _: &EndTask, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_end(false, window, cx);
    }

    fn end_tree(&mut self, _: &EndTree, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_end(true, window, cx);
    }

    fn restart_explorer(&mut self, _: &RestartExplorer, window: &mut Window, cx: &mut Context<Self>) {
        let Some((snap, keys, name)) = self.picked(cx) else {
            return;
        };
        let targets = batch_targets(&snap, &keys, false);
        if targets.is_empty() {
            window.push_notification(Notification::info(text::already_ended(&name)), cx);
            return;
        }
        let job = crate::blocking::run("hypertask-restart-explorer", move || {
            crate::win::process::restart_explorer(&targets)
        });
        cx.spawn_in(window, async move |_, cx| {
            let Some(result) = job.await else { return };
            let note = match result {
                Ok(()) => Notification::success(text::restarted_explorer()),
                Err(e) => Notification::error(text::explorer_failed(&e)),
            };
            let _ = cx.update(|window, cx| window.push_notification(note, cx));
        })
        .detach();
    }

    pub fn set_skip_end_confirm(&mut self, skip: bool) {
        self.skip_end_confirm = skip;
    }

    pub(crate) fn confirm_end(&mut self, tree: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((snap, keys, name)) = self.picked(cx) else {
            return;
        };
        let targets = batch_targets(&snap, &keys, tree);
        if targets.is_empty() {
            let note = if keys.len() == 1 { text::already_ended(&name) } else { text::already_ended_all().into() };
            window.push_notification(Notification::info(note), cx);
            return;
        }
        let batch = keys.len() > 1;
        if self.skip_end_confirm {
            self.end(targets, batch, window, cx);
            return;
        }

        let title: SharedString = match (keys.as_slice(), tree) {
            ([RowKey::Proc(k)], false) => text::confirm_end_process(&name, k.pid),
            ([_], false) => text::confirm_end_app(&name, targets.len()),
            ([_], true) => text::confirm_end_tree(&name, targets.len()),
            (many, false) => text::confirm_end_selected(many.len(), targets.len()),
            (many, true) => text::confirm_end_selected_trees(many.len(), targets.len()),
        }
        .into();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            let targets = targets.clone();
            alert
                .bg(cx.theme().popover)
                .title(title.clone())
                .description(text::unsaved_data_lost())
                .show_cancel(true)
                .ok_text(text::end())
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(text::cancel())
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.end(targets.clone(), batch, window, cx));
                    true
                })
        });
    }

    /// Efficiency mode for the selected processes and every process of the selected apps: on unless it is on in all of
    /// them already, as Task Manager's button toggles it.
    pub(crate) fn efficiency(&mut self, _: &Efficiency, window: &mut Window, cx: &mut Context<Self>) {
        let Some((snap, keys, name)) = self.picked(cx) else {
            return;
        };
        let on = !self.table.read(cx).delegate().selected_rows().all(|r| r.efficiency);
        let targets = batch_targets(&snap, &keys, false);
        if targets.is_empty() {
            return;
        }
        let elevated = self.elevated;
        let job = crate::blocking::run("hypertask-efficiency", move || set_efficiency_all(&targets, on));
        cx.spawn_in(window, async move |_, cx| {
            let Some(report) = job.await else { return };
            let Some((who, why)) = report.failed.first() else { return };
            let name = if name.is_empty() { name_of(Some(&snap), who) } else { name };
            let mut msg = text::efficiency_failed(&name, &why.to_string());
            if report.needs_admin() && !elevated {
                msg += " ";
                msg += text::restart_as_admin_hint();
            }
            let _ = cx.update(|window, cx| window.push_notification(Notification::error(msg), cx));
        })
        .detach();
    }

    /// Sets the priority class of the selected processes and every process of the selected apps.
    fn set_priority(&mut self, priority: Priority, window: &mut Window, cx: &mut Context<Self>) {
        let Some((snap, keys, name)) = self.picked(cx) else {
            return;
        };
        let targets = batch_targets(&snap, &keys, false);
        if targets.is_empty() {
            return;
        }
        let elevated = self.elevated;
        let job = crate::blocking::run("hypertask-priority", move || set_priority_all(&targets, priority));
        cx.spawn_in(window, async move |_, cx| {
            let Some(report) = job.await else { return };
            let msg = match report.failed.first() {
                None => Notification::success(text::priority_set(report.ended)),
                Some((who, why)) => {
                    let name = if name.is_empty() { name_of(Some(&snap), who) } else { name };
                    let mut msg = text::priority_failed(&name, &why.to_string());
                    if report.needs_admin() && !elevated {
                        msg += " ";
                        msg += text::restart_as_admin_hint();
                    }
                    Notification::error(msg)
                }
            };
            let _ = cx.update(|window, cx| window.push_notification(msg, cx));
        })
        .detach();
    }

    /// The selected row's program file name, which is what a rule is keyed by; `None` where the file is hidden.
    fn selected_exe_name(&self, cx: &mut Context<Self>) -> Option<String> {
        let row = self.table.read(cx).delegate().selected_row()?;
        row.exe.as_ref()?.file_name().map(|f| f.to_string_lossy().into_owned())
    }

    /// Remember (or forget) efficiency mode for the selected app: every future process of it starts efficient.
    fn rule_efficiency(&mut self, _: &RuleEfficiency, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.selected_exe_name(cx) else { return };
        let on = !crate::rules::rule_for(&self.rules, &name).is_some_and(|r| r.efficiency);
        crate::rules::set_efficiency(&mut self.rules, &name, on);
        self.store_rules(window, cx);
    }

    /// Remember a priority for the selected app (clicking the set one again clears it).
    fn set_rule_priority(&mut self, action: &crate::rules::SetRulePriority, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.selected_exe_name(cx) else { return };
        let current = crate::rules::rule_for(&self.rules, &name).and_then(|r| r.priority);
        let next = if current == Some(action.0) { None } else { Some(action.0) };
        crate::rules::set_priority(&mut self.rules, &name, next);
        self.store_rules(window, cx);
    }

    /// Persist the view's rules: one write at a time, in click order, to a temporary file renamed over
    /// the old one, and told to the collector once it lands. A file that did not parse at start is never
    /// overwritten; the user is told why instead.
    fn store_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = &self.rules_broken {
            window.push_notification(Notification::error(text::rules_failed(why)), cx);
            return;
        }
        self.sync_rules(cx);
        match crate::rules::save(self.rules.clone()) {
            Ok(saved) => {
                cx.spawn_in(window, async move |_, cx| {
                    match saved.await {
                        Ok(Ok(())) => {}
                        Ok(Err(why)) => {
                            let _ = cx.update(|window, cx| {
                                window.push_notification(Notification::error(text::rules_failed(&why)), cx)
                            });
                        }
                        Err(_) => {
                            let _ = cx.update(|window, cx| {
                                window.push_notification(Notification::error(text::rules_failed("the save was interrupted")), cx)
                            });
                        }
                    }
                })
                .detach();
            }
            Err(why) => window.push_notification(Notification::error(text::rules_failed(&why)), cx),
        }
    }

    /// The program's name searched for on the web, as Task Manager's "Search online".
    pub(crate) fn search_online(&mut self, _: &SearchOnline, _: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.table.read(cx).delegate().selected_row().cloned() else {
            return;
        };
        let file = row.exe.as_ref().and_then(|e| e.file_name()).map(|f| f.to_string_lossy().into_owned());
        let query = match file {
            Some(f) if f != row.name => format!("{f} {}", row.name),
            Some(f) => f,
            None => row.name.clone(),
        };
        cx.emit(crate::search::Requested(query));
    }

    /// The program file's Properties sheet.
    fn properties(&mut self, _: &Properties, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.table.read(cx).delegate().selected_row().cloned() else {
            return;
        };
        let Some(exe) = row.exe else {
            window.push_notification(Notification::warning(text::path_hidden(&row.name)), cx);
            return;
        };
        drop(crate::blocking::run("hypertask-properties", move || crate::win::shell::properties(&exe)));
    }

    /// Who is using the selected row's program file, as the context menu asks.
    fn who_uses_file(&mut self, _: &FileLockers, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.table.read(cx).delegate().selected_row().cloned() else {
            return;
        };
        let Some(exe) = row.exe else {
            window.push_notification(Notification::warning(text::path_hidden(&row.name)), cx);
            return;
        };
        self.file_lockers(vec![(*exe).clone()], window, cx);
    }

    /// Looks up who uses `paths` on a blocking thread (a folder walk can take as long as the disk wants),
    /// then shows the answer.
    fn file_lockers(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let job = crate::blocking::run("hypertask-filelock", move || {
            crate::win::filelock::holders_of(&paths)
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(report) = job.await else { return };
            let _ = this.update_in(cx, |this, window, cx| this.show_lockers(report, window, cx));
        })
        .detach();
    }

    fn show_lockers(
        &mut self,
        report: Result<crate::win::filelock::Answer, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = match report {
            Ok(answer) => answer,
            Err(e) => {
                window.push_notification(Notification::error(text::file_check_failed(&e)), cx);
                return;
            }
        };
        let incomplete = answer.cut_short || answer.skipped > 0;
        if answer.holders.is_empty() {
            let mut msg = text::no_process_using().to_string();
            if incomplete {
                msg += " ";
                msg += &text::file_check_truncated(answer.asked, answer.skipped);
            }
            if !self.elevated {
                msg += " ";
                msg += text::not_seen_hint();
            }
            window.push_notification(Notification::info(msg), cx);
            return;
        }
        // End only what the user picked. HyperTask itself never appears (its
        // own files are not registered by anyone), and critical processes are
        // shown unselected: terminate() refuses them outright, and leaving
        // them ticked would invite ending what Windows must keep.
        let own_pid = std::process::id();
        let endable: Vec<usize> = answer
            .holders
            .iter()
            .enumerate()
            .filter(|(_, h)| !h.critical && h.pid != 0 && h.pid != 4 && h.pid != own_pid)
            .map(|(ix, _)| ix)
            .collect();
        let picked = Rc::new(RefCell::new(endable.iter().cloned().collect::<HashSet<usize>>()));
        let label_of = |h: &crate::win::filelock::Holder| {
            let name = if h.display.is_empty() {
                text::pid_label(h.pid)
            } else {
                h.display.clone()
            };
            match &h.service_short {
                Some(service) => format!("{name} (PID {}) — {service}", h.pid),
                None => format!("{name} (PID {})", h.pid),
            }
        };
        let mut lines = String::new();
        for (ix, holder) in answer.holders.iter().enumerate() {
            if !lines.is_empty() {
                lines.push('\n');
            }
            lines += &label_of(holder);
            if !endable.contains(&ix) {
                lines += " ";
                lines += text::not_endable_note();
            }
        }
        if incomplete {
            lines.push('\n');
            lines += &text::file_check_truncated(answer.asked, answer.skipped);
        }
        if !self.elevated {
            lines.push('\n');
            lines += text::not_seen_hint();
        }
        let holders = answer.holders.clone();
        let labels: Vec<String> = holders.iter().map(&label_of).collect();
        let tickable = endable.clone();
        let title: SharedString = text::who_is_using().into();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            let picked = picked.clone();
            let holders = holders.clone();
            alert
                .bg(cx.theme().popover)
                .title(title.clone())
                .description(lines.clone())
                .content({
                    let picked = picked.clone();
                    let labels = labels.clone();
                    let tickable = tickable.clone();
                    // the content handed over carries the dialog's own side paddings, a new one would have none
                    move |content, _, _| {
                        content
                            .gap_1()
                            .children(
                                tickable
                                    .iter()
                                    .map(|&ix| {
                                        let toggle = picked.clone();
                                        let was = toggle.borrow().contains(&ix);
                                        Checkbox::new(SharedString::from(format!("holder-{ix}")))
                                            .label(labels[ix].clone())
                                            .checked(was)
                                            .on_click(move |checked, _, _cx| {
                                                if *checked {
                                                    toggle.borrow_mut().insert(ix);
                                                } else {
                                                    toggle.borrow_mut().remove(&ix);
                                                }
                                            })
                                    })
                                    .collect::<Vec<_>>(),
                            )
                    }
                })
                .show_cancel(true)
                .ok_text(text::end())
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(text::cancel())
                .on_ok(move |_, window, cx| {
                    let chosen: Vec<ProcKey> = holders
                        .iter()
                        .enumerate()
                        .filter(|(ix, _)| picked.borrow().contains(ix))
                        .map(|(_, h)| ProcKey {
                            pid: h.pid,
                            start_time: h.started,
                        })
                        .collect();
                    if !chosen.is_empty() {
                        let _ = this.update(cx, |this, cx| this.end(chosen, true, window, cx));
                    }
                    true
                })
        });
    }

    fn end(&mut self, targets: Vec<ProcKey>, batch: bool, window: &mut Window, cx: &mut Context<Self>) {
        let job = crate::blocking::run("hypertask-end", move || terminate_all(&targets));
        cx.spawn_in(window, async move |this, cx| {
            let Some(report) = job.await else { return };
            let _ = this.update_in(cx, |this, window, cx| this.report(report, batch, window, cx));
        })
        .detach();
    }

    /// The result of ending processes in one message. In a batch the processes Windows can't do without (and
    /// HyperTask itself) are counted as left alone rather than as failures: the user picked a whole list, not them.
    fn report(&mut self, mut report: KillReport, batch: bool, window: &mut Window, cx: &mut Context<Self>) {
        let protected = if batch {
            let before = report.failed.len();
            report.failed.retain(|(_, e)| *e != KillError::Protected);
            before - report.failed.len()
        } else {
            0
        };
        let note = if report.failed.is_empty() {
            let mut msg = if report.ended > 0 {
                text::ended_count(report.ended)
            } else if protected == 0 {
                text::already_ended_all().into()
            } else {
                String::new()
            };
            if protected > 0 {
                if !msg.is_empty() {
                    msg += " ";
                }
                msg += &text::left_alone(protected);
            }
            if report.ended > 0 {
                Notification::success(msg)
            } else {
                Notification::info(msg)
            }
        } else {
            let snap = self.table.read(cx).delegate().snap.clone();
            let (first, why) = &report.failed[0];
            let mut msg = text::could_not_end(&name_of(snap.as_deref(), first), &why.to_string());
            if report.failed.len() > 1 {
                msg += " ";
                msg += &text::still_running(report.failed.len() - 1);
            }
            if report.ended > 0 {
                msg += " ";
                msg += &text::ended_too(report.ended);
            }
            if protected > 0 {
                msg += " ";
                msg += &text::left_alone(protected);
            }
            if report.needs_admin() && !self.elevated {
                msg += " ";
                msg += text::restart_as_admin_hint();
            }
            Notification::error(msg)
        };
        window.push_notification(note, cx);
    }

    pub(crate) fn open_location(&mut self, _: &OpenLocation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.table.read(cx).delegate().selected_row().cloned() else {
            return;
        };
        let Some(exe) = row.exe else {
            window.push_notification(Notification::warning(text::path_hidden(&row.name)), cx);
            return;
        };
        let job = crate::blocking::run("hypertask-reveal", move || crate::win::shell::reveal(&exe));
        cx.spawn_in(window, async move |_, cx| {
            if let Some(Err(e)) = job.await {
                let _ = cx.update(|window, cx| {
                    window.push_notification(
                        Notification::error(text::explorer_failed(&e.to_string())),
                        cx,
                    )
                });
            }
        })
        .detach();
    }
}

impl Render for ProcessesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The rows that are sliding, fading in or out: this frame's places, and the next frame if any are still moving
        // (the view is cached, so it asks for its own redraws).
        let busy = self.table.update(cx, |t, cx| {
            if t.delegate_mut().tick(Instant::now()) {
                sync_selection(t, cx);
            }
            t.delegate().anim.busy()
        });
        // 60 frames a second at most, whatever the display does: a drawn frame of the table costs far more than one
        // of a chart, and the eye does not need more for a row sliding a few rows
        let wait = match busy {
            Busy::Idle => None,
            Busy::Frame => Some(FRAME),
            Busy::After(wait) => Some(wait),
        };
        // the inspector opening or closing is drawn at the same rate; shut, it asks for nothing
        let progress = self.drawer.frame(Instant::now());
        let wait = if self.drawer.moving() { Some(wait.map_or(FRAME, |w| w.min(FRAME))) } else { wait };
        if let Some(wait) = wait
            && !self.frame_armed
        {
            self.frame_armed = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.frame_armed = false;
                    cx.notify();
                });
            })
            .detach();
        }
        // what the list area says: the table, a skeleton while the first snapshot is on its way, or why there are no rows
        let waited = self.born.elapsed();
        let (loaded, row_count, query, animate) = {
            let d = self.table.read(cx).delegate();
            (d.snap.is_some(), d.rows.len(), d.view.filter.clone(), d.anim.animate())
        };
        let shape = empty::layout(&Facts { loaded, waited, error: None, rows: row_count, query: &query });
        if !loaded && !self.check_armed && let Some(wait) = empty::next_change(waited) {
            // one redraw when the skeleton is due, and one when the wait becomes a stall
            self.check_armed = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.check_armed = false;
                    cx.notify();
                });
            })
            .detach();
        }
        if empty::needs_frames(&shape.body, animate) {
            window.request_animation_frame();
        }
        let pal = self.look.map_or_else(|| Palette::dark(None), |l| l.palette);
        let has_header = matches!(shape.body, Body::Data);
        let list: AnyElement = match shape.body {
            Body::Data => DataTable::new(&self.table).stripe(true).header_row_height(HEADER_H).into_any_element(),
            Body::Blank => div().size_full().into_any_element(),
            Body::Skeleton => crate::skeleton::rows(&pal, 14, crate::skeleton::phase_now(animate)),
            Body::Stalled | Body::Failed(_) => {
                empty::empty_state(&pal, "icons/hourglass.svg", text::not_answered_yet().into(), None)
            }
            Body::NoMatch(q) => {
                let this = cx.entity().downgrade();
                empty::empty_state(
                    &pal,
                    "icons/search-x.svg",
                    text::no_processes_match(&q),
                    Some((
                        text::clear_search().into(),
                        Box::new(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.clear_search(window, cx));
                        }),
                    )),
                )
            }
            Body::Empty => empty::empty_state(&pal, "icons/search-x.svg", text::no_data().into(), None),
        };
        // what the inspector shows, made only while it is on screen: a shut drawer does no work
        let drawer_open = self.drawer.open;
        let drawn = (drawer_open || progress > 0.002).then(|| {
            let content = self.card(window, cx);
            let (curves, icon) = self.table.update(cx, |t, _| {
                let d = t.delegate_mut();
                let key = match &content {
                    Content::Process(p) => Some(RowKey::Proc(p.key)),
                    Content::Group(g) => Some(g.key.clone()),
                    _ => None,
                };
                let curves = match &key {
                    Some(k) => [d.series(k, Metric::Cpu), d.series(k, Metric::Memory)],
                    None => [None, None],
                };
                let exe = match &content {
                    Content::Process(p) => Some(p.exe.clone().map_or_else(|| crate::icons::GENERIC_EXE.clone(), Arc::new)),
                    Content::Group(g) => Some(g.exe.clone().map_or_else(|| crate::icons::GENERIC_EXE.clone(), Arc::new)),
                    _ => None,
                };
                (curves, exe.and_then(|e| d.icons.get(&e)))
            });
            // the colours are known from the first frame; a view without them has nothing to draw
            self.look.map(|look| {
                let panel = Panel { content: &content, look: &look, icon, curves, caches: &self.curve_caches, analysis: self.analysis.as_deref() };
                (look, card_view::panel(panel, cx))
            })
        });
        let width = inspector::clamp_width(self.drawer.width, f32::from(window.viewport_size().width) - 176.0);
        let d = self.table.read(cx).delegate();
        let mode = d.view.mode;
        let order_frozen = d.order_frozen;
        // a section's heading is not a process: it is never part of the selection
        let has_selection = !d.selection.is_empty();
        let multi = d.selection.is_multi();
        let selected_count = d.selection.len();
        let columns = d.columns.clone();
        let efficient = has_selection && d.selected_rows().all(|r| r.efficiency);
        let has_exe = d.selected_row().is_some_and(|r| r.exe.is_some());
        let is_explorer_selected =
            !multi && d.selected_row().is_some_and(|r| is_explorer_exe(r.exe.as_deref().map(PathBuf::as_path)));
        // the priority the selected rows share, to mark it in the menu
        let mut priorities = d.selected_rows().map(|r| r.priority);
        let first = priorities.next().flatten();
        let priority = first.filter(|p| priorities.all(|q| q == Some(*p)));
        let text_color = self.look.map_or(cx.theme().foreground, |l| l.palette.text);

        let border = self.look.map_or(cx.theme().border, |l| l.palette.border);
        // the capsule goes where the chosen button was drawn last frame; until the buttons have been drawn once it
        // waits, rather than guessing their widths
        let (seg_x, seg_w) = self.seg.frame(mode, window);
        let (hover_bg, chosen_bg, secondary) = self.look.map_or(
            (cx.theme().secondary, cx.theme().secondary_active, cx.theme().muted_foreground),
            |l| (l.palette.hover, l.palette.tab_active, l.palette.text_secondary),
        );
        let slots = self.seg.slots.clone();
        let mode_button = |id: &'static str, label: &'static str, m: ViewMode| {
            let slot = slots.clone();
            let chosen = mode == m;
            div()
                .id(id)
                .relative()
                .h(px(24.))
                .px_2p5()
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_sm()
                .cursor_pointer()
                .text_color(if chosen { text_color } else { secondary })
                .when(!chosen, |el| el.hover(|s| s.bg(hover_bg)))
                .child(
                    canvas(move |b, _, _| slot.set(m, b), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_mode(m, cx)))
        };

        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::end_task))
            .on_action(cx.listener(Self::end_tree))
            .on_action(cx.listener(Self::restart_explorer))
            .on_action(cx.listener(Self::open_location))
            .on_action(cx.listener(Self::efficiency))
            .on_action(cx.listener(Self::rule_efficiency))
            .on_action(cx.listener(Self::set_rule_priority))
            .on_action(cx.listener(Self::search_online))
            .on_action(cx.listener(Self::properties))
            .on_action(cx.listener(Self::back))
            .on_action(cx.listener(Self::open_inspector))
            .on_action(cx.listener(Self::copy_name))
            .on_action(cx.listener(|this, _: &CopyDetails, window, cx| this.copy_details(window, cx)))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.extend(-1, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.extend(1, cx)))
            .on_action(cx.listener(|this, _: &PriorityIdle, w, cx| this.set_priority(Priority::Idle, w, cx)))
            .on_action(cx.listener(|this, _: &PriorityBelowNormal, w, cx| {
                this.set_priority(Priority::BelowNormal, w, cx)
            }))
            .on_action(cx.listener(|this, _: &PriorityNormal, w, cx| this.set_priority(Priority::Normal, w, cx)))
            .on_action(cx.listener(|this, _: &PriorityAboveNormal, w, cx| {
                this.set_priority(Priority::AboveNormal, w, cx)
            }))
            .on_action(cx.listener(|this, _: &PriorityHigh, w, cx| this.set_priority(Priority::High, w, cx)))
            .on_action(cx.listener(Self::who_uses_file))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let paths: Vec<PathBuf> = paths.paths().to_vec();
                if !paths.is_empty() {
                    this.file_lockers(paths, window, cx);
                }
            }))
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        Input::new(&self.search)
                            .small()
                            .w(px(240.))
                            // the box gives a little before anything is cut, never below 160 px
                            .min_w(px(160.))
                            .flex_shrink_1()
                            .prefix(Icon::new(IconName::Search).small())
                            .cleanable(true),
                    )
                    .when(!multi, |bar| {
                        bar.child(
                            // one segmented control: the three views are one choice, not three actions
                            h_flex()
                                .relative()
                                .gap_0p5()
                                .p_0p5()
                                .rounded_md()
                                .border_1()
                                .border_color(border)
                                .when_some(seg_w.filter(|w| *w > 0.), |el, w| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top(px(2.))
                                            .bottom(px(2.))
                                            .left(px(seg_x))
                                            .w(px(w))
                                            .rounded(px(5.))
                                            .bg(chosen_bg),
                                    )
                                })
                                .child(mode_button("mode-types", text::mode_types(), ViewMode::Types))
                                .child(mode_button("mode-list", text::mode_list(), ViewMode::List))
                                .child(mode_button("mode-tree", text::mode_tree(), ViewMode::Tree)),
                        )
                    })
                    // Two ways to make the list hold still (the user, 2026-12-18): the order only, or everything.
                    .child(
                        h_flex()
                            .gap_0p5()
                            .child(
                                Button::new("freeze-order")
                                    .icon(Icon::new(IconName::Info).path("icons/list-ordered.svg"))
                                    .small()
                                    .ghost()
                                    .selected(order_frozen)
                                    .tooltip(format!("{}: {}", text::freeze_order(), text::freeze_order_tip()))
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_order_frozen(cx))),
                            )
                            .child(
                                Button::new("freeze-all")
                                    .icon(Icon::new(IconName::Info).path("icons/snowflake.svg"))
                                    .small()
                                    .ghost()
                                    .selected(self.frozen_all)
                                    .tooltip(format!("{}: {}", text::freeze_all(), text::freeze_all_tip()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let on = !this.frozen_all;
                                        this.frozen_all = on;
                                        cx.emit(FreezeAll(on));
                                        cx.notify();
                                    })),
                            ),
                    )
                    // with several rows selected the bar is theirs: how many, and what to do with all of them
                    .when(multi, |bar| {
                        bar.child(
                            div()
                                .px_2()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_color)
                                .child(text::n_selected(selected_count)),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("inspector-toggle")
                            .icon(Icon::new(IconName::Info).path(if drawer_open {
                                "icons/panel-right-close.svg"
                            } else {
                                "icons/panel-right-open.svg"
                            }))
                            .small()
                            .ghost()
                            .selected(drawer_open)
                            .tooltip(text::details())
                            .on_click(cx.listener(move |this, _, window, cx| this.set_inspector(!drawer_open, window, cx))),
                    )
                    .child(
                        Button::new("columns")
                            .icon(Icon::new(IconName::Info).path("icons/columns-3.svg"))
                            .small()
                            .ghost()
                            .tooltip(text::columns_button())
                            .dropdown_menu(columns_menu(cx.entity().downgrade(), columns.clone())),
                    )
                    .child(
                        // the secondary actions are icons with their names as tooltips (the user, 2026-12-18: the bar
                        // didn't fit unless the window was very wide); End task keeps its word
                        Button::new("priority")
                            .icon(Icon::new(IconName::Info).path("icons/gauge.svg"))
                            .tooltip(text::priority())
                            .small()
                            .ghost()
                            .dropdown_caret(true)
                            .disabled(!has_selection)
                            // highest first, as Task Manager lists them
                            .dropdown_menu(move |menu, _, _| {
                                Priority::ALL.iter().rev().fold(menu, |menu: PopupMenu, p| {
                                    menu.menu_with_check(text::priority_name(*p), priority == Some(*p), priority_action(*p))
                                })
                            }),
                    )
                    .child(
                        Button::new("efficiency")
                            .icon(Icon::new(IconName::Info).path("icons/leaf.svg"))
                            .tooltip(text::efficiency_mode())
                            .small()
                            .ghost()
                            .selected(efficient)
                            .disabled(!has_selection)
                            .on_click(cx.listener(|this, _, window, cx| this.efficiency(&Efficiency, window, cx))),
                    )
                    .child(
                        Button::new("reveal")
                            .icon(Icon::new(IconName::Info).path("icons/folder-open.svg"))
                            .tooltip(text::open_location())
                            .small()
                            .ghost()
                            .disabled(!has_exe)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_location(&OpenLocation, window, cx)
                            })),
                    )
                    .child(
                        Button::new("end-tree")
                            .icon(Icon::new(IconName::Info).path("icons/list-tree.svg"))
                            .tooltip(text::end_tree())
                            .small()
                            .ghost()
                            .disabled(!has_selection)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_end(true, window, cx)
                            })),
                    )
                    .child(if is_explorer_selected {
                        Button::new("restart-explorer")
                            .label(text::restart())
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restart_explorer(&RestartExplorer, window, cx)
                            }))
                    } else {
                        Button::new("end-task")
                            .label(text::end())
                            .small()
                            .danger()
                            .disabled(!has_selection)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_end(false, window, cx)
                            }))
                    }),
            )
            .child(
                div()
                    .id("process-table")
                    .flex_1()
                    .min_h_0()
                    // the inspector lies over the table's right edge
                    .relative()
                    // its edge dragged: the width follows the pointer, wherever in the window it goes
                    .on_drag_move(cx.listener(|this, e: &DragMoveEvent<EdgeDrag>, _, cx| {
                        let (right, x, whole) =
                            (f32::from(e.bounds.right()), f32::from(e.event.position.x), f32::from(e.bounds.size.width));
                        this.set_inspector_width(inspector::dragged_width(right, x, whole), cx);
                    }))
                    // a refresh does not reorder the rows under a pointer that is busy on them (`anim`)
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        let inside = *inside;
                        this.table.update(cx, |t, _| t.delegate_mut().pointer_in(inside));
                    }))
                    .on_scroll(cx.listener(|this, _: &ScrollEvent, _, cx| {
                        this.table.update(cx, |t, _| t.delegate_mut().pointer_stirred());
                    }))
                    .child(list)
                    // A right click on the header offers the Columns button's menu, as in Task Manager; the left one
                    // sorts. The strip lies over the whole header, its paddings and sort arrows included, and lets
                    // everything but the right click through to it.
                    .when(has_header, |el| {
                        el.child(
                            div()
                                .id("header-columns")
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(HEADER_H)
                                .context_menu(columns_menu(cx.entity().downgrade(), columns)),
                        )
                    })
                    .when_some(drawn.flatten(), |el, (look, panel)| {
                        el.child(
                            div()
                                .id("inspector")
                                .absolute()
                                .top_0()
                                .bottom_0()
                                // it slides in from the right as it fades in
                                .right(px(-(1.0 - progress) * inspector::SLIDE))
                                .w(px(width))
                                .opacity(progress)
                                .bg(look.palette.card_bg)
                                .border_l_1()
                                .border_color(look.palette.border)
                                .shadow_md()
                                // a click on the drawer is not a click on the table behind it
                                .occlude()
                                .child(panel)
                                .child(
                                    div()
                                        .id("inspector-edge")
                                        .absolute()
                                        .left(px(-3.))
                                        .top_0()
                                        .bottom_0()
                                        .w(px(7.))
                                        .cursor_col_resize()
                                        .tooltip(|window, cx| Tooltip::new(text::resize_tip()).build(window, cx))
                                        .on_drag(EdgeDrag, |drag, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.new(|_| drag.clone())
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, e: &MouseDownEvent, _, cx| {
                                                // a double click gives the usual width back
                                                if e.click_count == 2 {
                                                    this.set_inspector_width(inspector::DEFAULT_WIDTH, cx);
                                                }
                                            }),
                                        ),
                                ),
                        )
                    }),
            )
    }
}

/// The column picker: every column with a tick on those shown; the name stays. Each pick closes the menu.
fn columns_menu(
    view: WeakEntity<ProcessesView>,
    columns: ColumnSet,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        let menu = Col::ALL.iter().fold(menu, |menu: PopupMenu, c| {
            let (view, c) = (view.clone(), *c);
            menu.item(
                PopupMenuItem::new(c.title()).checked(columns.contains(c)).disabled(c.pinned()).on_click(
                    move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.toggle_column(c, cx));
                    },
                ),
            )
        });
        let view = view.clone();
        menu.separator().item(
            PopupMenuItem::new(text::reset_columns()).disabled(columns.is_default()).on_click(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| this.reset_columns(cx));
            }),
        )
    }
}

/// Where the view switch's buttons were drawn, for its sliding capsule.
#[derive(Default)]
struct Slots {
    buttons: std::cell::Cell<[Option<Bounds<Pixels>>; 3]>,
}

/// The first button's distance from the switch's inside edge: its `p_0p5`.
const SEG_INSET: f32 = 2.;

impl Slots {
    fn set(&self, mode: ViewMode, b: Bounds<Pixels>) {
        let mut all = self.buttons.get();
        all[seg_index(mode)] = Some(b);
        self.buttons.set(all);
    }

    /// The chosen button's left edge inside the switch and its width, counted from the first button: the
    /// switch's own measured box did not line up with its buttons.
    fn place(&self, mode: ViewMode) -> Option<(f32, f32)> {
        let all = self.buttons.get();
        let first = all[0]?;
        let b = all[seg_index(mode)]?;
        Some((SEG_INSET + f32::from(b.origin.x - first.origin.x), f32::from(b.size.width)))
    }
}

fn seg_index(mode: ViewMode) -> usize {
    match mode {
        ViewMode::Types => 0,
        ViewMode::List => 1,
        ViewMode::Tree => 2,
    }
}

/// The view switch's capsule: its place and width on springs, on a clock of its own.
struct Segment {
    slots: Rc<Slots>,
    clock: crate::motion::clock::Clock,
    x: crate::motion::spring::Motion,
    w: crate::motion::spring::Motion,
    /// Nothing measured yet: the first place is taken at once, not slid to from the left edge.
    placed: bool,
    /// One frame was asked for to measure the buttons: never more, so a switch that is not drawn (several rows
    /// selected) costs no frames while it waits.
    asked: bool,
    animate: bool,
}

impl Default for Segment {
    fn default() -> Self {
        use crate::motion::springs::SNAPPY;
        Self {
            slots: Rc::default(),
            clock: crate::motion::clock::Clock::new(),
            x: crate::motion::spring::Motion::at(SNAPPY, 0.),
            w: crate::motion::spring::Motion::at(SNAPPY, 0.),
            placed: false,
            asked: false,
            animate: true,
        }
    }
}

impl Segment {
    /// Where the capsule is drawn this frame, and a frame more asked for while it moves.
    fn frame(&mut self, mode: ViewMode, window: &mut Window) -> (f32, Option<f32>) {
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let Some((x, w)) = self.slots.place(mode) else {
            // drawn this frame, measured for the next one
            if !self.asked {
                self.asked = true;
                window.request_animation_frame();
            }
            return (0., None);
        };
        let animate = self.animate && self.placed;
        self.x.set_target(x, now, animate);
        self.w.set_target(w, now, animate);
        self.placed = true;
        if self.x.running(now) || self.w.running(now) {
            window.request_animation_frame();
        }
        (self.x.value(now), Some(self.w.value(now)))
    }
}


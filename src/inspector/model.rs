//! What the inspector says about the selection, as plain data: one card per kind of selection, the sections it shows,
//! the actions it offers, and the text the Copy buttons put on the clipboard. Nothing here touches a window, so the
//! rules are tested without one.

use std::path::PathBuf;

use crate::app::{Device, device_label, devices};
use crate::format;
use crate::perf;
use crate::procs::model::{Row, RowKey, app_key, batch_targets, real_parents};
use crate::snapshot::{ProcInfo, ProcKey, Snapshot};
use crate::text;
use crate::win::hwinfo::Hardware;
use crate::win::process::{Details, Priority};

/// A value that is read when the inspector asks for it, and may not come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lazy<T> {
    Loading,
    Ready(T),
    /// Windows refused it, the process has gone, or the read took too long.
    Unavailable,
}

/// What a group or several processes add up to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub processes: usize,
    pub cpu: f32,
    pub memory: u64,
    pub read_bps: u64,
    pub write_bps: u64,
    /// The busiest engine's share of each process added up, held to 100.
    pub gpu: f32,
    /// The collector already converted process traffic to bits per second. `None` when any process is uncounted.
    pub net_bps: Option<u64>,
    pub handles: u64,
    pub threads: u64,
}

impl Totals {
    pub fn of<'a>(procs: impl IntoIterator<Item = &'a ProcInfo>) -> Totals {
        let mut t = Totals { net_bps: Some(0), ..Totals::default() };
        for p in procs {
            t.processes += 1;
            t.cpu += p.cpu;
            t.memory += p.memory;
            t.read_bps += p.io_read_bps;
            t.write_bps += p.io_write_bps;
            t.gpu += p.gpu;
            t.net_bps = t.net_bps.zip(p.net_bps).map(|(a, b)| a + b);
            t.handles += u64::from(p.handles);
            t.threads += u64::from(p.threads);
        }
        t.cpu = t.cpu.min(100.0);
        t.gpu = t.gpu.min(100.0);
        t
    }
}

/// A process's parent as the snapshot knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parent {
    None,
    Alive { name: String, pid: u32 },
    /// The parent exited (or its PID now belongs to a younger process).
    Ended(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessCard {
    pub key: ProcKey,
    pub name: String,
    pub exe: Option<PathBuf>,
    pub parent: Parent,
    pub totals: Totals,
    pub page_faults: u64,
    pub private_bytes: u64,
    pub pagefile_bytes: u64,
    pub priority: Option<Priority>,
    pub efficiency: bool,
    pub details: Lazy<Details>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub key: ProcKey,
    pub name: String,
    pub cpu: f32,
    pub memory: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupCard {
    pub key: RowKey,
    pub name: String,
    pub exe: Option<PathBuf>,
    pub totals: Totals,
    pub priority: Option<Priority>,
    pub efficiency: bool,
    /// The busiest first.
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MultiCard {
    /// Rows selected (a group counts once, whatever it holds).
    pub rows: usize,
    pub names: Vec<String>,
    pub totals: Totals,
}

/// One device on the "This PC" card.
#[derive(Clone, Debug, PartialEq)]
pub struct PcItem {
    pub device: Device,
    pub title: String,
    /// The device's own name ("AMD Ryzen 5 5600G"), once the hardware is read.
    pub subtitle: Option<String>,
    /// How loaded it is now.
    pub headline: Option<String>,
    /// More live figures.
    pub lines: Vec<String>,
    /// What the machine has: the lines under Performance's charts. Shown nowhere here, but part of "Copy specs".
    pub specs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Nothing is selected: the machine.
    Pc(Vec<PcItem>),
    Process(Box<ProcessCard>),
    Group(Box<GroupCard>),
    Multi(MultiCard),
}

/// What the inspector is asked to describe.
pub struct Describe<'a> {
    pub snap: Option<&'a Snapshot>,
    /// The selected rows in the table's order.
    pub rows: &'a [&'a Row],
    pub hardware: Option<&'a Hardware>,
    /// The lazily read details of a process, from the cache.
    pub details: &'a dyn Fn(ProcKey) -> Lazy<Details>,
}

/// The card for the selection: the machine when nothing is selected, else a process, a group or several rows. A row
/// whose process has already left the snapshot falls back to the machine.
pub fn describe(input: &Describe) -> Content {
    let pc = || Content::Pc(pc_items(input.snap, input.hardware));
    let Some(snap) = input.snap else { return pc() };
    match input.rows {
        [] => pc(),
        [row] => match &row.key {
            RowKey::Proc(k) => match snap.procs.iter().position(|p| p.key() == *k) {
                Some(i) => Content::Process(Box::new(process_card(snap, i, row, (input.details)(*k)))),
                None => pc(),
            },
            RowKey::App(app) => {
                let mut members: Vec<&ProcInfo> = snap.procs.iter().filter(|p| app_key(p) == *app).collect();
                if members.is_empty() {
                    return pc();
                }
                members.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)).then(a.pid.cmp(&b.pid)));
                Content::Group(Box::new(GroupCard {
                    key: row.key.clone(),
                    name: row.name.clone(),
                    exe: row.exe.as_ref().map(|e| (**e).clone()),
                    totals: Totals::of(members.iter().copied()),
                    priority: row.priority,
                    efficiency: row.efficiency,
                    members: members
                        .iter()
                        .map(|p| Member { key: p.key(), name: p.name.clone(), cpu: p.cpu, memory: p.memory })
                        .collect(),
                }))
            }
            RowKey::Section(_) => pc(),
        },
        rows => {
            let keys: Vec<&RowKey> = rows.iter().map(|r| &r.key).collect();
            let targets = batch_targets(snap, keys, false);
            let procs: Vec<&ProcInfo> = snap.procs.iter().filter(|p| targets.contains(&p.key())).collect();
            Content::Multi(MultiCard {
                rows: rows.len(),
                names: rows.iter().map(|r| r.name.clone()).collect(),
                totals: Totals::of(procs),
            })
        }
    }
}

fn process_card(snap: &Snapshot, i: usize, row: &Row, details: Lazy<Details>) -> ProcessCard {
    let p = &snap.procs[i];
    let parent = match (real_parents(&snap.procs)[i], p.parent) {
        (Some(pi), _) => Parent::Alive { name: snap.procs[pi].name.clone(), pid: snap.procs[pi].pid },
        // PID 0 is the parent of the idle process and of itself: no parent worth naming
        (None, Some(pid)) if pid != 0 && pid != p.pid => Parent::Ended(pid),
        _ => Parent::None,
    };
    ProcessCard {
        key: p.key(),
        name: row.name.clone(),
        exe: p.exe.as_ref().map(|e| (**e).clone()),
        parent,
        totals: Totals::of([p]),
        page_faults: p.page_faults,
        private_bytes: p.private_bytes,
        pagefile_bytes: p.pagefile_bytes,
        priority: Priority::from_base(p.base_priority),
        efficiency: p.efficiency,
        details,
    }
}

/// The machine, device by device: its load now, and (once read) what it is.
fn pc_items(snap: Option<&Snapshot>, hw: Option<&Hardware>) -> Vec<PcItem> {
    devices(snap)
        .into_iter()
        .map(|device| PcItem {
            device,
            title: device_label(device, snap),
            subtitle: hw.and_then(|h| perf::subtitle(device, h)),
            headline: snap.and_then(|s| headline(device, s)),
            lines: snap.map(|s| perf::details(device, s)).unwrap_or_default(),
            specs: hw.map(|h| perf::hardware_details(device, h)).unwrap_or_default(),
        })
        .collect()
}

fn headline(device: Device, s: &Snapshot) -> Option<String> {
    let d = &s.devices;
    match device {
        Device::Cpu => Some(format::percent(s.cpu_total)),
        Device::Memory if s.mem_total > 0 => Some(format::used_of_total(s.mem_used, s.mem_total)),
        Device::Memory => None,
        Device::Disk(n) => d.disks.iter().find(|x| x.number == n).map(|x| format::percent(x.active)),
        Device::Network => d
            .net_rx_bps
            .zip(d.net_tx_bps)
            .map(|(rx, tx)| text::tile_net(&format::bits(rx.saturating_mul(8)), &format::bits(tx.saturating_mul(8)))),
        Device::Gpu => d.gpu.map(format::percent),
        // not listed on the card (`devices` has no power panel)
        Device::Power => None,
    }
}

/// The blocks the inspector shows for a card, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// The last half minute of CPU and memory.
    Curves,
    Identity,
    Resources,
    Totals,
    Members,
    Devices,
    Actions,
}

pub fn sections(c: &Content) -> Vec<Section> {
    match c {
        Content::Pc(_) => vec![Section::Devices],
        Content::Process(_) => vec![Section::Curves, Section::Identity, Section::Resources, Section::Actions],
        Content::Group(_) => vec![Section::Curves, Section::Totals, Section::Members, Section::Actions],
        Content::Multi(_) => vec![Section::Totals, Section::Actions],
    }
}

/// Which buttons the actions row has. Where a button would act on one program's file (its location, a web search), it
/// is left out for several rows, as the toolbar disables them; where there is nothing to act on, nothing is offered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Actions {
    pub end: bool,
    pub end_tree: bool,
    pub priority: bool,
    pub efficiency: bool,
    pub open_location: bool,
    pub search_online: bool,
    pub copy: bool,
}

pub fn actions(c: &Content) -> Actions {
    match c {
        Content::Pc(_) => Actions { copy: true, ..Actions::default() },
        Content::Process(p) => Actions {
            end: true,
            end_tree: true,
            priority: true,
            efficiency: true,
            open_location: p.exe.is_some(),
            search_online: true,
            copy: true,
        },
        Content::Group(g) => Actions {
            end: true,
            end_tree: true,
            priority: true,
            efficiency: true,
            open_location: g.exe.is_some(),
            search_online: true,
            copy: true,
        },
        Content::Multi(_) => Actions { end: true, end_tree: true, priority: true, efficiency: true, copy: true, ..Actions::default() },
    }
}

/// One line of the Identity section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Path,
    CommandLine,
    Owner,
    Parent,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Field::Path => text::field_path(),
            Field::CommandLine => text::field_command_line(),
            Field::Owner => text::field_owner(),
            Field::Parent => text::field_parent(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    Text(String),
    Loading,
    Unavailable,
}

impl Shown {
    /// The words for it where a text is wanted (the copy, a tooltip).
    pub fn words(&self) -> String {
        match self {
            Shown::Text(t) => t.clone(),
            Shown::Loading => text::reading().into(),
            Shown::Unavailable => text::not_available().into(),
        }
    }
}

/// The Identity section's lines. The path, command line and owner are always there (saying why when they cannot be
/// read); the parent only when the process has one.
pub fn identity(p: &ProcessCard) -> Vec<(Field, Shown)> {
    let lazy = |pick: fn(&Details) -> Option<&String>| match &p.details {
        Lazy::Loading => Shown::Loading,
        Lazy::Ready(d) => pick(d).cloned().map_or(Shown::Unavailable, Shown::Text),
        Lazy::Unavailable => Shown::Unavailable,
    };
    let mut v = vec![
        (Field::Path, p.exe.as_ref().map_or(Shown::Unavailable, |e| Shown::Text(e.to_string_lossy().into_owned()))),
        (Field::CommandLine, lazy(|d| d.command_line.as_ref())),
        (Field::Owner, lazy(|d| d.owner.as_ref())),
    ];
    match &p.parent {
        Parent::None => {}
        Parent::Alive { name, pid } => v.push((Field::Parent, Shown::Text(text::parent_alive(name, *pid)))),
        Parent::Ended(pid) => v.push((Field::Parent, Shown::Text(text::parent_ended(*pid)))),
    }
    v
}

/// The Resources section's lines: label and value.
pub fn resources(p: &ProcessCard) -> Vec<(&'static str, String)> {
    let t = &p.totals;
    let mut v = vec![
        (text::card_cpu(), format::percent(t.cpu)),
        (text::card_memory(), format::bytes(t.memory)),
        (text::field_private_bytes(), format::bytes(p.private_bytes)),
        (text::field_page_file(), format::bytes(p.pagefile_bytes)),
        (text::field_read(), format::rate(t.read_bps)),
        (text::field_write(), format::rate(t.write_bps)),
    ];
    if t.gpu > 0.0 {
        v.push((text::card_gpu(), format::percent(t.gpu)));
    }
    if let Some(n) = t.net_bps {
        v.push((text::card_network(), format::bits(n)));
    }
    v.extend([
        (text::field_handles(), t.handles.to_string()),
        (text::field_threads(), t.threads.to_string()),
        (text::field_page_faults(), p.page_faults.to_string()),
    ]);
    v
}

/// The Totals section's lines, for a group or several rows.
pub fn totals_lines(t: &Totals) -> Vec<(&'static str, String)> {
    let mut v = vec![
        (text::tab_processes(), t.processes.to_string()),
        (text::card_cpu(), format::percent(t.cpu)),
        (text::card_memory(), format::bytes(t.memory)),
        (text::field_read(), format::rate(t.read_bps)),
        (text::field_write(), format::rate(t.write_bps)),
    ];
    if t.gpu > 0.0 {
        v.push((text::card_gpu(), format::percent(t.gpu)));
    }
    if let Some(n) = t.net_bps {
        v.push((text::card_network(), format::bits(n)));
    }
    v.extend([(text::field_handles(), t.handles.to_string()), (text::field_threads(), t.threads.to_string())]);
    v
}

/// The name the card goes by in its header.
pub fn title(c: &Content) -> String {
    match c {
        Content::Pc(_) => text::this_pc().into(),
        Content::Process(p) => p.name.clone(),
        Content::Group(g) => g.name.clone(),
        Content::Multi(m) => text::n_selected(m.rows),
    }
}

/// The line under the title.
pub fn subtitle(c: &Content) -> Option<String> {
    match c {
        Content::Pc(_) => None,
        Content::Process(p) => Some(text::pid_label(p.key.pid)),
        Content::Group(g) => Some(text::n_processes(g.totals.processes)),
        Content::Multi(m) => Some(text::n_processes(m.totals.processes)),
    }
}

/// Ctrl+C: the name, or the names of the selected rows, one to a line.
pub fn copy_name(c: &Content) -> Option<String> {
    match c {
        Content::Pc(_) => None,
        Content::Process(p) => Some(p.name.clone()),
        Content::Group(g) => Some(g.name.clone()),
        Content::Multi(m) => Some(m.names.join("\r\n")),
    }
}

/// How many members or names a copy lists at most: a browser with hundreds of processes does not fill the clipboard.
const COPY_LIST_CAP: usize = 200;

/// Ctrl+Shift+C and the Copy button: the card as structured text, every line "label: value".
pub fn copy_text(c: &Content) -> String {
    let mut out: Vec<String> = Vec::new();
    fn line(out: &mut Vec<String>, label: &str, value: &str) {
        out.push(text::detail(label, value));
    }
    match c {
        Content::Pc(items) => {
            for item in items {
                out.push(match &item.subtitle {
                    Some(s) => format!("{}: {s}", item.title),
                    None => item.title.clone(),
                });
                out.extend(item.headline.iter().map(|h| format!("  {h}")));
                out.extend(item.lines.iter().chain(&item.specs).map(|l| format!("  {l}")));
            }
        }
        Content::Process(p) => {
            out.push(text::parent_alive(&p.name, p.key.pid));
            for (field, shown) in identity(p) {
                line(&mut out, field.label(), &shown.words());
            }
            if let Some(pr) = p.priority {
                line(&mut out, text::priority(), text::priority_name(pr));
            }
            for (label, value) in resources(p) {
                line(&mut out, label, &value);
            }
        }
        Content::Group(g) => {
            out.push(g.name.clone());
            if let Some(e) = &g.exe {
                line(&mut out, text::field_path(), &e.to_string_lossy());
            }
            for (label, value) in totals_lines(&g.totals) {
                line(&mut out, label, &value);
            }
            out.push(format!("{}:", text::section_members()));
            for m in g.members.iter().take(COPY_LIST_CAP) {
                out.push(format!("  {} ({}): {} {}, {}", m.name, text::pid_label(m.key.pid), text::card_cpu(), format::percent(m.cpu), format::bytes(m.memory)));
            }
        }
        Content::Multi(m) => {
            out.push(format!("{} ({})", text::n_selected(m.rows), text::n_processes(m.totals.processes)));
            for (label, value) in totals_lines(&m.totals) {
                line(&mut out, label, &value);
            }
            out.extend(m.names.iter().take(COPY_LIST_CAP).map(|n| format!("  {n}")));
        }
    }
    out.join("\r\n")
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use std::sync::Arc;

    use super::{
        Actions, Content, Field, Describe, Lazy, Parent, Section, Shown, Totals, actions, copy_name, copy_text, describe,
        identity, resources, sections, subtitle, title,
    };
    use crate::procs::model::{Row, RowKey, app_key};
    use crate::snapshot::{ProcInfo, Snapshot};
    use crate::win::process::Details;

    fn proc(pid: u32, parent: Option<u32>, name: &str, exe: Option<&str>, start: u64, cpu: f32, mem: u64) -> ProcInfo {
        ProcInfo {
            pid,
            parent,
            name: name.into(),
            exe: exe.map(|e| Arc::new(e.into())),
            description: None,
            efficiency: false,
            has_window: false,
            windows_component: false,
            start_time: start,
            cpu,
            memory: mem,
            io_bps: 30,
            gpu: 3.0,
            net_bps: Some(100),
            io_read_bps: 10,
            io_write_bps: 20,
            handles: 5,
            page_faults: 7,
            private_bytes: 4096,
            pagefile_bytes: 2048,
            threads: 2,
            base_priority: 8,
            leak: None,
        }
    }

    fn snap(procs: Vec<ProcInfo>) -> Snapshot {
        Snapshot {
            taken: std::time::Instant::now(),
            procs,
            threads: 0,
            handles: 0,
            net_per_process: true,
            cpu_total: 12.0,
            mem_used: 4 << 30,
            mem_total: 16 << 30,
            devices: Default::default(),
            mem_committed: None,
            mem_cached: None,
            uptime_secs: 0,
            collect_ms: 1,
            power: Default::default(),
        }
    }

    fn row(p: &ProcInfo) -> Row {
        Row {
            key: RowKey::Proc(p.key()),
            name: p.name.clone(),
            lname: p.name.to_lowercase(),
            pid: Some(p.pid),
            exe: p.exe.clone(),
            cpu: p.cpu,
            memory: p.memory,
            io_bps: p.io_bps,
            gpu: p.gpu,
            net_bps: p.net_bps,
            efficiency: false,
            priority: None,
            extra: Default::default(),
            depth: 0,
            expandable: false,
            expanded: false,
            members: 1,
            leak: None,
        }
    }

    fn group_row(name: &str, p: &ProcInfo) -> Row {
        Row { key: RowKey::App(app_key(p)), name: name.into(), members: 2, expandable: true, ..row(p) }
    }

    fn loading(_: crate::snapshot::ProcKey) -> Lazy<Details> {
        Lazy::Loading
    }

    fn describe_rows(s: Option<&Snapshot>, rows: &[&Row], details: &dyn Fn(crate::snapshot::ProcKey) -> Lazy<Details>) -> Content {
        describe(&Describe { snap: s, rows, hardware: None, details })
    }

    fn sample() -> Snapshot {
        snap(vec![
            proc(4, Some(0), "System", None, 1, 0.0, 10),
            proc(100, Some(4), "host.exe", Some(r"C:\a\host.exe"), 10, 1.0, 100),
            proc(200, Some(100), "child.exe", Some(r"C:\a\child.exe"), 20, 5.0, 300),
            proc(201, Some(100), "child.exe", Some(r"C:\a\child.exe"), 21, 9.0, 200),
        ])
    }

    #[test]
    fn nothing_selected_is_the_machine() {
        let s = sample();
        let c = describe_rows(Some(&s), &[], &loading);
        assert!(matches!(&c, Content::Pc(items) if items.iter().any(|i| i.title == crate::text::card_cpu())));
        assert_eq!(sections(&c), vec![Section::Devices]);
        assert_eq!(title(&c), "This PC");
        assert_eq!(subtitle(&c), None);
        // before any snapshot there is still a card
        assert!(matches!(describe_rows(None, &[], &loading), Content::Pc(_)));
    }

    #[test]
    fn one_process_has_curves_identity_resources_and_actions() {
        let s = sample();
        let r = row(&s.procs[2]);
        let c = describe_rows(Some(&s), &[&r], &loading);
        assert_eq!(sections(&c), vec![Section::Curves, Section::Identity, Section::Resources, Section::Actions]);
        assert_eq!(title(&c), "child.exe");
        assert_eq!(subtitle(&c).as_deref(), Some("PID 200"));
        let Content::Process(p) = &c else { panic!("a process") };
        assert_eq!(p.parent, Parent::Alive { name: "host.exe".into(), pid: 100 });
        assert_eq!((p.page_faults, p.private_bytes, p.pagefile_bytes), (7, 4096, 2048));
        assert_eq!(p.totals.handles, 5);
        // the lines show every resource the snapshot has
        let labels: Vec<_> = resources(p).into_iter().map(|(l, _)| l).collect();
        assert!(labels.contains(&"Handles") && labels.contains(&"Page faults") && labels.contains(&"GPU"));
    }

    #[test]
    fn a_parent_that_was_reused_or_is_gone_is_not_named() {
        // pid 100 now belongs to a process younger than the child
        let s = snap(vec![
            proc(100, Some(4), "new.exe", Some(r"C:\n.exe"), 500, 0.0, 1),
            proc(200, Some(100), "child.exe", Some(r"C:\c.exe"), 20, 0.0, 1),
            proc(300, Some(999), "orphan.exe", Some(r"C:\o.exe"), 30, 0.0, 1),
            proc(0, Some(0), "Idle", None, 0, 0.0, 0),
        ]);
        let get = |i: usize| match describe_rows(Some(&s), &[&row(&s.procs[i])], &loading) {
            Content::Process(p) => p.parent,
            other => panic!("{other:?}"),
        };
        assert_eq!(get(1), Parent::Ended(100));
        assert_eq!(get(2), Parent::Ended(999));
        assert_eq!(get(3), Parent::None);
    }

    #[test]
    fn identity_says_why_a_line_is_missing() {
        let s = sample();
        let at = |d: Lazy<Details>, i: usize| {
            let r = row(&s.procs[i]);
            match describe_rows(Some(&s), &[&r], &move |_| d.clone()) {
                Content::Process(p) => identity(&p),
                other => panic!("{other:?}"),
            }
        };
        // still reading: the path is known, the rest is on its way
        let v = at(Lazy::Loading, 2);
        assert_eq!(v[0], (Field::Path, Shown::Text(r"C:\a\child.exe".into())));
        assert_eq!((v[1].1.clone(), v[2].1.clone()), (Shown::Loading, Shown::Loading));
        // read
        let d = Details { command_line: Some("child.exe --x".into()), owner: Some("PC\\me".into()) };
        let v = at(Lazy::Ready(d), 2);
        assert_eq!(v[1], (Field::CommandLine, Shown::Text("child.exe --x".into())));
        assert_eq!(v[2], (Field::Owner, Shown::Text("PC\\me".into())));
        assert_eq!(v[3].0, Field::Parent);
        // refused: no path (a protected process), no command line, no owner, and no parent line for the system
        let v = at(Lazy::Unavailable, 0);
        assert_eq!(v.iter().map(|(f, _)| *f).collect::<Vec<_>>(), vec![Field::Path, Field::CommandLine, Field::Owner]);
        assert!(v.iter().all(|(_, s)| *s == Shown::Unavailable));
        // read, but Windows gave no command line: the same words
        let v = at(Lazy::Ready(Details::default()), 2);
        assert_eq!((v[1].1.clone(), v[2].1.clone()), (Shown::Unavailable, Shown::Unavailable));
    }

    #[test]
    fn a_group_lists_its_members_busiest_first_and_adds_them_up() {
        let s = sample();
        let g = group_row("Child", &s.procs[2]);
        let c = describe_rows(Some(&s), &[&g], &loading);
        assert_eq!(sections(&c), vec![Section::Curves, Section::Totals, Section::Members, Section::Actions]);
        let Content::Group(g) = &c else { panic!("a group") };
        assert_eq!(g.members.iter().map(|m| m.key.pid).collect::<Vec<_>>(), vec![201, 200]);
        assert_eq!((g.totals.processes, g.totals.memory), (2, 500));
        assert!((g.totals.cpu - 14.0).abs() < 1e-4);
        assert_eq!(g.totals.handles, 10);
        assert_eq!(subtitle(&c).as_deref(), Some("2 processes"));
    }

    #[test]
    fn several_rows_are_added_up_once_each() {
        let s = sample();
        let (a, b) = (row(&s.procs[2]), group_row("Child", &s.procs[2]));
        // a process and the group that holds it: the process counts once
        let c = describe_rows(Some(&s), &[&a, &b], &loading);
        let Content::Multi(m) = &c else { panic!("several") };
        assert_eq!((m.rows, m.totals.processes), (2, 2));
        assert_eq!(sections(&c), vec![Section::Totals, Section::Actions]);
        assert_eq!(title(&c), "2 selected");
        // a plain pair
        let h = row(&s.procs[1]);
        let c = describe_rows(Some(&s), &[&h, &a], &loading);
        let Content::Multi(m) = &c else { panic!("several") };
        assert_eq!((m.totals.processes, m.totals.memory), (2, 400));
    }

    #[test]
    fn inspector_network_rates_match_the_process_table_in_bits_per_second() {
        let mut s = sample();
        s.procs[2].net_bps = Some(1_000_000);
        s.procs[3].net_bps = Some(2_000_000);
        let (a, b) = (row(&s.procs[2]), row(&s.procs[3]));
        let group = group_row("Child", &s.procs[2]);
        // Copy uses the same resource and total lines as the visible cards.
        let network = |rows: &[&Row]| {
            let text = copy_text(&describe_rows(Some(&s), rows, &loading));
            text.lines().find(|line| line.starts_with("Network:")).unwrap().to_owned()
        };
        assert_eq!(
            [network(&[&a]), network(&[&group]), network(&[&a, &b])],
            ["Network: 1.0 Mbps", "Network: 3.0 Mbps", "Network: 3.0 Mbps"]
        );
    }

    #[test]
    fn a_traffic_total_is_unknown_when_any_process_is_uncounted() {
        let mut procs = [proc(1, None, "a", None, 1, 0.0, 1), proc(2, None, "b", None, 2, 0.0, 1)];
        procs[1].net_bps = None;
        assert_eq!(Totals::of(procs.iter()).net_bps, None);
        procs[1].net_bps = Some(5);
        assert_eq!(Totals::of(procs.iter()).net_bps, Some(105));
        // and loads never pass the whole machine
        let busy: Vec<_> = (0..4).map(|i| proc(i, None, "x", None, 1, 60.0, 1)).collect();
        assert_eq!(Totals::of(busy.iter()).cpu, 100.0);
    }

    #[test]
    fn the_buttons_follow_what_is_selected() {
        let s = sample();
        let p = describe_rows(Some(&s), &[&row(&s.procs[2])], &loading);
        let a = actions(&p);
        assert!(a.end && a.end_tree && a.priority && a.efficiency && a.open_location && a.search_online && a.copy);
        // a process whose file cannot be read has no location to open
        let sys = describe_rows(Some(&s), &[&row(&s.procs[0])], &loading);
        assert!(!actions(&sys).open_location);
        // several rows: a batch, not a file
        let (x, y) = (row(&s.procs[1]), row(&s.procs[2]));
        let m = describe_rows(Some(&s), &[&x, &y], &loading);
        assert_eq!(
            actions(&m),
            Actions { end: true, end_tree: true, priority: true, efficiency: true, copy: true, ..Actions::default() }
        );
        // the machine: only Copy specs
        let pc = describe_rows(Some(&s), &[], &loading);
        assert_eq!(actions(&pc), Actions { copy: true, ..Actions::default() });
    }

    #[test]
    fn copy_text_has_a_line_for_every_fact() {
        let s = sample();
        let d = Details { command_line: Some(r#""C:\a\child.exe" --x"#.into()), owner: Some("PC\\me".into()) };
        let c = describe_rows(Some(&s), &[&row(&s.procs[2])], &move |_| Lazy::Ready(d.clone()));
        let t = copy_text(&c);
        for want in [
            "child.exe (PID 200)",
            r"Path: C:\a\child.exe",
            r#"Command line: "C:\a\child.exe" --x"#,
            "Owner: PC\\me",
            "Parent: host.exe (PID 100)",
            "Priority: Normal",
            "Handles: 5",
            "Threads: 2",
            "Page faults: 7",
        ] {
            assert!(t.lines().any(|l| l.contains(want)), "{want:?} missing from\n{t}");
        }
        // a line break is the one Windows programs paste as a line break
        assert!(t.contains("\r\n"));
        // still reading: the copy says so instead of leaving the line out
        let c = describe_rows(Some(&s), &[&row(&s.procs[2])], &loading);
        assert!(copy_text(&c).contains("Owner: Reading"));
        // the group lists its members
        let g = group_row("Child", &s.procs[2]);
        let t = copy_text(&describe_rows(Some(&s), &[&g], &loading));
        assert!(t.contains("child.exe (PID 201)") && t.contains("child.exe (PID 200)"), "{t}");
        // the machine
        let t = copy_text(&describe_rows(Some(&s), &[], &loading));
        assert!(t.contains("CPU") && t.contains("Memory"), "{t}");
    }

    #[test]
    fn ctrl_c_copies_the_names() {
        let s = sample();
        let (a, b) = (row(&s.procs[1]), row(&s.procs[2]));
        assert_eq!(copy_name(&describe_rows(Some(&s), &[&a], &loading)).as_deref(), Some("host.exe"));
        assert_eq!(copy_name(&describe_rows(Some(&s), &[&a, &b], &loading)).as_deref(), Some("host.exe\r\nchild.exe"));
        assert_eq!(copy_name(&describe_rows(Some(&s), &[], &loading)), None);
    }

    #[test]
    fn a_row_whose_process_has_left_falls_back_to_the_machine() {
        let s = sample();
        let gone = row(&proc(999, None, "gone.exe", None, 5, 0.0, 1));
        assert!(matches!(describe_rows(Some(&s), &[&gone], &loading), Content::Pc(_)));
        let empty_group = group_row("None", &proc(1, None, "z", Some(r"C:\nowhere\z.exe"), 1, 0.0, 1));
        assert!(matches!(describe_rows(Some(&s), &[&empty_group], &loading), Content::Pc(_)));
    }
}

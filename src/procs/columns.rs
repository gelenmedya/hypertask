//! Which columns the process table shows, and in what order. The first seven are the ones Windows' Task Manager has;
//! the rest are optional and come from the picker (the Columns button). The set is kept between runs, by the columns'
//! saved names, so a name that is later reworded or translated still finds its column.

use std::collections::{BTreeMap, HashMap};

use super::model::SortKey;
use crate::text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Col {
    Name,
    Pid,
    Cpu,
    Memory,
    Io,
    Gpu,
    Net,
    Threads,
    Handles,
    /// Private bytes: what the process committed for itself.
    Commit,
    PageFile,
    PageFaults,
    DiskRead,
    DiskWrite,
    Priority,
    // Comparison columns never enter the normal column picker or saved layout.
    MemoryChange,
    HandlesChange,
    ThreadsChange,
}

impl Col {
    /// Every column, in the order the picker lists them.
    pub const ALL: [Col; 15] = [
        Col::Name,
        Col::Pid,
        Col::Cpu,
        Col::Memory,
        Col::Io,
        Col::Gpu,
        Col::Net,
        Col::Threads,
        Col::Handles,
        Col::Commit,
        Col::PageFile,
        Col::PageFaults,
        Col::DiskRead,
        Col::DiskWrite,
        Col::Priority,
    ];

    /// The name the saved state uses.
    pub fn key(self) -> &'static str {
        match self {
            Col::Name => "name",
            Col::Pid => "pid",
            Col::Cpu => "cpu",
            Col::Memory => "mem",
            Col::Io => "io",
            Col::Gpu => "gpu",
            Col::Net => "net",
            Col::Threads => "threads",
            Col::Handles => "handles",
            Col::Commit => "commit",
            Col::PageFile => "pagefile",
            Col::PageFaults => "faults",
            Col::DiskRead => "read",
            Col::DiskWrite => "write",
            Col::Priority => "priority",
            Col::MemoryChange => "memory-change",
            Col::HandlesChange => "handles-change",
            Col::ThreadsChange => "threads-change",
        }
    }

    pub fn from_key(key: &str) -> Option<Col> {
        Col::ALL.into_iter().find(|c| c.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Col::Name => text::col_name(),
            Col::Pid => text::col_pid(),
            Col::Cpu => text::col_cpu(),
            Col::Memory => text::col_memory(),
            Col::Io => text::col_io(),
            Col::Gpu => text::col_gpu(),
            Col::Net => text::col_network(),
            Col::Threads => text::col_threads(),
            Col::Handles => text::col_handles(),
            Col::Commit => text::col_commit(),
            Col::PageFile => text::col_page_file(),
            Col::PageFaults => text::col_page_faults(),
            Col::DiskRead => text::col_disk_read(),
            Col::DiskWrite => text::col_disk_write(),
            Col::Priority => text::priority(),
            Col::MemoryChange => text::memory_change(),
            Col::HandlesChange => text::handles_change(),
            Col::ThreadsChange => text::threads_change(),
        }
    }

    pub fn width(self) -> f32 {
        match self {
            Col::Name => 300.0,
            Col::Pid => 80.0,
            // room for the chart that sits beside the number
            Col::Cpu => 110.0,
            Col::Memory => 130.0,
            Col::Io | Col::DiskRead | Col::DiskWrite => 110.0,
            Col::Gpu => 90.0,
            Col::Net => 100.0,
            Col::Threads | Col::Handles | Col::PageFaults => 90.0,
            Col::Commit | Col::PageFile => 110.0,
            Col::Priority => 120.0,
            Col::MemoryChange | Col::HandlesChange | Col::ThreadsChange => 120.0,
        }
    }

    pub fn sort(self) -> SortKey {
        match self {
            Col::Name => SortKey::Name,
            Col::Pid => SortKey::Pid,
            Col::Cpu => SortKey::Cpu,
            Col::Memory => SortKey::Memory,
            Col::Io => SortKey::Io,
            Col::Gpu => SortKey::Gpu,
            Col::Net => SortKey::Net,
            Col::Threads => SortKey::Threads,
            Col::Handles => SortKey::Handles,
            Col::Commit => SortKey::Commit,
            Col::PageFile => SortKey::PageFile,
            Col::PageFaults => SortKey::PageFaults,
            Col::DiskRead => SortKey::DiskRead,
            Col::DiskWrite => SortKey::DiskWrite,
            Col::Priority => SortKey::Priority,
            Col::MemoryChange => SortKey::MemoryChange,
            Col::HandlesChange => SortKey::HandlesChange,
            Col::ThreadsChange => SortKey::ThreadsChange,
        }
    }

    /// CPU, memory, I/O, GPU and network: the columns whose cells are filled by load.
    pub fn heat(self) -> bool {
        matches!(self, Col::Cpu | Col::Memory | Col::Io | Col::Gpu | Col::Net)
    }

    /// On until the user turns it off: Task Manager's own.
    pub fn default_on(self) -> bool {
        matches!(self, Col::Name | Col::Pid | Col::Cpu | Col::Memory | Col::Io | Col::Gpu | Col::Net)
    }

    /// The name stays: a table of numbers with no name says nothing.
    pub fn pinned(self) -> bool {
        self == Col::Name
    }
}

/// The columns shown, in order. Always starts with the name.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnSet {
    order: Vec<Col>,
    /// A width belongs to the column even while it is hidden or after its header moves (31).
    widths: HashMap<Col, f32>,
}

impl Default for ColumnSet {
    fn default() -> Self {
        Self {
            order: Col::ALL.into_iter().filter(|c| c.default_on()).collect(),
            widths: HashMap::new(),
        }
    }
}

impl ColumnSet {
    pub fn comparison() -> Self {
        Self {
            order: vec![Col::Name, Col::Pid, Col::Memory, Col::MemoryChange, Col::HandlesChange, Col::ThreadsChange],
            widths: HashMap::from([(Col::Name, 210.0), (Col::Pid, 72.0)]),
        }
    }

    pub fn cols(&self) -> &[Col] {
        &self.order
    }

    pub fn contains(&self, c: Col) -> bool {
        self.order.contains(&c)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn width(&self, c: Col) -> f32 {
        self.widths.get(&c).copied().unwrap_or_else(|| c.width())
    }

    fn set_width(&mut self, c: Col, width: f32) {
        // The table's resize limits also keep a damaged file from hiding a column (31).
        if width == c.width() || !(20.0..=1200.0).contains(&width) {
            self.widths.remove(&c);
        } else {
            self.widths.insert(c, width);
        }
    }

    /// A resize reports all visible widths, in the current order.
    pub fn resized(&mut self, widths: impl IntoIterator<Item = f32>) {
        for (i, width) in widths.into_iter().take(self.order.len()).enumerate() {
            self.set_width(self.order[i], width);
        }
    }

    pub fn restore_widths(&mut self, widths: &BTreeMap<String, f32>) {
        for (key, &width) in widths {
            if let Some(c) = Col::from_key(key) {
                self.set_width(c, width);
            }
        }
    }

    pub fn saved_widths(&self) -> BTreeMap<String, f32> {
        self.widths.iter().map(|(c, &w)| (c.key().to_string(), w)).collect()
    }

    /// From saved names. A name that is not a column (a file from a newer version) and a repeated one are dropped, the
    /// name column is put first whatever the file says, and a list with no column in it at all gives the default.
    pub fn from_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> Self {
        let mut cols: Vec<Col> = Vec::new();
        for c in keys.into_iter().filter_map(Col::from_key) {
            if !cols.contains(&c) {
                cols.push(c);
            }
        }
        if cols.is_empty() {
            return Self::default();
        }
        cols.retain(|c| !c.pinned());
        cols.insert(0, Col::Name);
        Self { order: cols, widths: HashMap::new() }
    }

    /// The saved names, in order.
    pub fn keys(&self) -> Vec<&'static str> {
        self.order.iter().map(|c| c.key()).collect()
    }

    /// The set with `c` shown or hidden. A column turned on comes last; the name cannot be turned off.
    pub fn toggled(&self, c: Col) -> Self {
        let mut next = self.clone();
        if let Some(at) = next.order.iter().position(|x| *x == c) {
            if !c.pinned() {
                next.order.remove(at);
            }
        } else {
            next.order.push(c);
        }
        next
    }

    /// The column at `from` moved to place `to` (by dragging its header). The name stays first, and no place is
    /// outside the table.
    pub fn moved(&self, from: usize, to: usize) -> Self {
        let n = self.order.len();
        if from >= n || to >= n || from == to || from == 0 || to == 0 {
            return self.clone();
        }
        let mut next = self.clone();
        let c = next.order.remove(from);
        next.order.insert(to, c);
        next
    }
}

#[cfg(test)]
mod tests {
    use super::{Col, ColumnSet};

    #[test]
    fn the_default_is_task_managers_columns_with_the_name_first() {
        let d = ColumnSet::default();
        assert_eq!(d.keys(), ["name", "pid", "cpu", "mem", "io", "gpu", "net"]);
        assert!(d.is_default());
    }

    #[test]
    fn widths_follow_the_columns_through_moves_and_the_picker() {
        let mut set = ColumnSet::from_keys(["name", "pid", "cpu"]);
        set.resized([310.5, 85., 125.]);
        let mut moved = set.moved(2, 1);
        assert_eq!(moved.width(Col::Cpu), 125.);
        moved.resized([310.5, 140., 85.]);
        let mut hidden = moved.toggled(Col::Cpu);
        hidden.resized([310.5, 92.]);
        let shown = hidden.toggled(Col::Cpu);
        assert_eq!(shown.width(Col::Cpu), 140.);
        assert_eq!(shown.width(Col::Pid), 92.);
        assert_eq!(shown.width(Col::Name), 310.5);
    }

    #[test]
    fn a_resize_alone_enables_reset_until_the_default_width_is_back() {
        let mut set = ColumnSet::default();
        let defaults: Vec<_> = set.cols().iter().copied().map(Col::width).collect();
        let mut wider = defaults.clone();
        wider[0] += 100.;
        set.resized(wider);
        assert!(!set.is_default());
        assert_eq!(set.saved_widths().len(), 1);
        set.resized(defaults);
        assert!(set.is_default());
    }

    #[test]
    fn the_saved_names_are_unique_and_read_back() {
        for (i, a) in Col::ALL.iter().enumerate() {
            assert_eq!(Col::from_key(a.key()), Some(*a));
            for b in &Col::ALL[i + 1..] {
                assert_ne!(a.key(), b.key());
            }
        }
        let set = ColumnSet::default().toggled(Col::Threads).toggled(Col::Pid);
        assert_eq!(ColumnSet::from_keys(set.keys()), set);
    }

    #[test]
    fn a_damaged_list_falls_back_and_a_strange_one_is_cleaned() {
        assert!(ColumnSet::from_keys([]).is_default());
        assert!(ColumnSet::from_keys(["nope", "", "CPU"]).is_default(), "nothing valid: the default");
        // unknown names and repeats are dropped, the name goes first
        let s = ColumnSet::from_keys(["cpu", "bogus", "cpu", "name", "handles"]);
        assert_eq!(s.keys(), ["name", "cpu", "handles"]);
        // a list without the name still has it
        assert_eq!(ColumnSet::from_keys(["mem"]).keys(), ["name", "mem"]);
    }

    #[test]
    fn a_column_turned_on_comes_last_and_the_name_cannot_be_turned_off() {
        let s = ColumnSet::default().toggled(Col::Handles);
        assert_eq!(s.cols().last(), Some(&Col::Handles));
        assert!(!s.toggled(Col::Handles).contains(Col::Handles));
        assert!(s.toggled(Col::Name).contains(Col::Name));
        assert_eq!(s.toggled(Col::Name), s);
    }

    #[test]
    fn dragging_a_header_moves_it_but_never_the_name_and_never_off_the_table() {
        let s = ColumnSet::default();
        let moved = s.moved(3, 1);
        assert_eq!(moved.keys(), ["name", "mem", "pid", "cpu", "io", "gpu", "net"]);
        assert_eq!(s.moved(0, 3), s, "the name is pinned");
        assert_eq!(s.moved(3, 0), s, "and nothing goes in front of it");
        assert_eq!(s.moved(2, 99), s);
        assert_eq!(s.moved(99, 2), s);
        assert_eq!(s.moved(2, 2), s);
    }

    #[test]
    fn every_column_sorts_by_a_key_of_its_own() {
        for c in Col::ALL {
            let k = c.sort();
            assert_eq!(Col::ALL.iter().filter(|o| o.sort() == k).count(), 1, "{:?}", c);
        }
    }
}

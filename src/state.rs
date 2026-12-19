//! What HyperTask keeps between runs: the window's place and size, the page it was on, the rail's width, and the
//! Processes view. One small JSON file, read once at the start and written a moment after something changes. A
//! missing or damaged file means the defaults; it never stops the program from starting.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The window's smallest size: below it the pages stop being usable.
pub const MIN_WIDTH: f32 = 520.;
pub const MIN_HEIGHT: f32 = 420.;
pub const DEFAULT_WIDTH: f32 = 1100.;
pub const DEFAULT_HEIGHT: f32 = 720.;

/// A rectangle in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    #[serde(flatten)]
    pub rect: Rect,
    /// Maximized: `rect` is then where the window goes when restored.
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSort {
    pub key: String,
    pub desc: bool,
}

/// Everything saved. Every field has a default, so a file from an older or newer version still reads, and a
/// field that doesn't parse costs only that field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: Option<SavedWindow>,
    pub page: Option<String>,
    /// The rail shows icons only (the user's choice; a narrow window collapses it on its own as well).
    pub rail_collapsed: bool,
    pub view_mode: Option<String>,
    pub sort: Option<SavedSort>,
    /// The inspector drawer is open, and how wide the user made it (`None`: the usual width).
    pub inspector_open: bool,
    pub inspector_width: Option<f32>,
    /// The Processes table's columns by their saved names, in order (`procs::columns`).
    pub columns: Option<Vec<String>>,
    /// Each Performance card's chart size (`perf::ChartSize::key`) by its device (`Device::key`); a card not named
    /// has the usual (medium) size.
    pub chart_sizes: Option<std::collections::BTreeMap<String, String>>,
}

impl State {
    /// A damaged file, or one that isn't JSON, gives the defaults. A field of the wrong type gives its own default
    /// and keeps the rest.
    pub fn parse(text: &str) -> State {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return State::default();
        };
        let Some(map) = value.as_object() else {
            return State::default();
        };
        fn field<T: serde::de::DeserializeOwned + Default>(
            map: &serde_json::Map<String, serde_json::Value>,
            name: &str,
        ) -> T {
            map.get(name).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
        }
        State {
            window: field(map, "window"),
            page: field(map, "page"),
            rail_collapsed: field(map, "rail_collapsed"),
            view_mode: field(map, "view_mode"),
            sort: field(map, "sort"),
            inspector_open: field(map, "inspector_open"),
            inspector_width: field(map, "inspector_width"),
            columns: field(map, "columns"),
            chart_sizes: field(map, "chart_sizes"),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Where the file lives: next to rustyfiles' settings when `RUSTYFILES_CONFIG_DIR` points at a test folder (so a
/// try-copy never touches the real state), else `%LOCALAPPDATA%\HyperTask`.
pub fn path_from(test_dir: Option<std::ffi::OsString>, local_app_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(dir) = test_dir.filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("hypertask-state.json"));
    }
    local_app_data
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("HyperTask").join("state.json"))
}

pub fn path() -> Option<PathBuf> {
    path_from(std::env::var_os("RUSTYFILES_CONFIG_DIR"), std::env::var_os("LOCALAPPDATA"))
}

/// The folder HyperTask's own small files live in (the per-app rules): `$HYPERTASK_CONFIG_DIR` (a test copy's, so
/// it touches nothing of the real one), else `%APPDATA%\hypertask`; `None` keeps nothing.
pub fn config_dir() -> Option<PathBuf> {
    config_dir_from(std::env::var_os("HYPERTASK_CONFIG_DIR"), std::env::var_os("APPDATA"))
}

fn config_dir_from(override_dir: Option<std::ffi::OsString>, appdata: Option<std::ffi::OsString>) -> Option<PathBuf> {
    match override_dir.filter(|d| !d.is_empty()) {
        Some(d) => Some(PathBuf::from(d)),
        None => appdata.filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("hypertask")),
    }
}

/// Read once at the start, on the way to opening the window: a small local file.
pub fn load() -> State {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| State::parse(&t)).unwrap_or_default()
}

/// Written whole to a temporary file next to it and moved into place, so a crash half-way leaves the old file.
/// Called on a thread of its own, never the interface's.
pub fn save(state: &State, path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, state.to_json())?;
    std::fs::rename(&tmp, path)
}

/// The window's rectangle, kept only when it still lands on a screen: a monitor unplugged since the last run must not
/// leave the window out of reach. A saved window needs at least `GRAB` pixels of its title bar's width on a screen to
/// be grabbed.
pub fn fit(saved: &SavedWindow, screens: &[Rect]) -> Option<Rect> {
    const GRAB: f32 = 120.;
    let r = saved.rect;
    let finite = [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite());
    if !finite || r.w > 16_384. || r.h > 16_384. {
        return None;
    }
    let r = Rect { w: r.w.max(MIN_WIDTH), h: r.h.max(MIN_HEIGHT), ..r };
    let title = Rect { h: 40., ..r };
    let grabbable = screens.iter().any(|s| {
        let w = (title.x + title.w).min(s.x + s.w) - title.x.max(s.x);
        let h = (title.y + title.h).min(s.y + s.h) - title.y.max(s.y);
        w >= GRAB && h >= 20.
    });
    grabbable.then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Vec<Rect> {
        vec![Rect { x: 0., y: 0., w: 1920., h: 1080. }]
    }

    fn window(x: f32, y: f32, w: f32, h: f32) -> SavedWindow {
        SavedWindow { rect: Rect { x, y, w, h }, maximized: false }
    }

    #[test]
    fn a_state_survives_a_round_trip() {
        let s = State {
            window: Some(SavedWindow { maximized: true, ..window(10., 20., 1000., 700.) }),
            page: Some("services".into()),
            rail_collapsed: true,
            view_mode: Some("tree".into()),
            sort: Some(SavedSort { key: "cpu".into(), desc: true }),
            inspector_open: true,
            inspector_width: Some(412.5),
            columns: Some(vec!["name".into(), "cpu".into(), "threads".into()]),
            chart_sizes: Some([("cpu".to_string(), "large".to_string())].into_iter().collect()),
        };
        assert_eq!(State::parse(&s.to_json()), s);
    }

    #[test]
    fn the_columns_survive_through_the_column_set_and_a_wrong_list_costs_only_itself() {
        use crate::procs::columns::{Col, ColumnSet};
        let set = ColumnSet::default().toggled(Col::Handles).toggled(Col::Pid).moved(2, 1);
        let s = State { columns: Some(set.keys().into_iter().map(String::from).collect()), ..State::default() };
        let back = State::parse(&s.to_json());
        let read = ColumnSet::from_keys(back.columns.as_ref().unwrap().iter().map(String::as_str));
        assert_eq!(read, set, "the same columns in the same order");
        // a list of the wrong type is no list; the other fields stay
        let bad = State::parse(r#"{"columns": "cpu", "page": "services"}"#);
        assert_eq!(bad.columns, None);
        assert_eq!(bad.page.as_deref(), Some("services"));
        let mixed = State::parse(r#"{"columns": [1, 2]}"#);
        assert_eq!(mixed.columns, None);
        // an absent list gives the default columns
        assert!(ColumnSet::from_keys(State::default().columns.iter().flatten().map(String::as_str)).is_default());
    }

    #[test]
    fn a_damaged_file_gives_the_defaults() {
        assert_eq!(State::parse(""), State::default());
        assert_eq!(State::parse("not json {"), State::default());
        assert_eq!(State::parse("[1,2,3]"), State::default());
        assert_eq!(State::parse("null"), State::default());
        // cut off half-way, as a crash while writing would leave a file written in place
        let s = State { page: Some("services".into()), ..State::default() };
        let json = s.to_json();
        assert_eq!(State::parse(&json[..json.len() / 2]), State::default());
    }

    #[test]
    fn a_field_of_the_wrong_type_costs_only_that_field() {
        let s = State::parse(r#"{"window": "big", "page": "performance", "rail_collapsed": 3, "sort": {"key": "cpu", "desc": true}}"#);
        assert_eq!(s.window, None);
        assert_eq!(s.page.as_deref(), Some("performance"));
        assert!(!s.rail_collapsed);
        assert_eq!(s.sort, Some(SavedSort { key: "cpu".into(), desc: true }));
        // unknown fields from a newer version are ignored
        assert_eq!(State::parse(r#"{"inspector": {"w": 340}}"#), State::default());
    }

    #[test]
    fn the_inspector_keeps_its_state_and_a_wrong_field_costs_only_itself() {
        let s = State::parse(r#"{"inspector_open": true, "inspector_width": 380}"#);
        assert!(s.inspector_open);
        assert_eq!(s.inspector_width, Some(380.0));
        let s = State::parse(r#"{"inspector_open": "yes", "inspector_width": "wide", "page": "services"}"#);
        assert!(!s.inspector_open);
        assert_eq!(s.inspector_width, None);
        assert_eq!(s.page.as_deref(), Some("services"));
        // closed and at the usual width is what no file at all gives
        assert!(!State::default().inspector_open && State::default().inspector_width.is_none());
    }

    #[test]
    fn the_file_is_written_whole_and_read_back() {
        let dir = std::env::temp_dir().join(format!("hypertask-state-test-{}", std::process::id()));
        let file = dir.join("nested").join("state.json");
        let s = State { page: Some("performance".into()), rail_collapsed: true, ..State::default() };
        save(&s, &file).unwrap();
        assert_eq!(State::parse(&std::fs::read_to_string(&file).unwrap()), s);
        assert!(!file.with_extension("json.tmp").exists(), "the temporary file is moved into place");
        // saving again replaces it
        let t = State { page: Some("services".into()), ..s };
        save(&t, &file).unwrap();
        assert_eq!(State::parse(&std::fs::read_to_string(&file).unwrap()), t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_rules_folder_is_the_override_else_appdata() {
        let dir = |o: Option<&str>, a: Option<&str>| config_dir_from(o.map(Into::into), a.map(Into::into));
        assert_eq!(dir(Some(r"D:\t"), Some(r"C:\A")), Some(PathBuf::from(r"D:\t")));
        assert_eq!(dir(Some(""), Some(r"C:\A")), Some(PathBuf::from(r"C:\A\hypertask")));
        assert_eq!(dir(None, None), None);
    }

    #[test]
    fn a_test_folder_keeps_a_try_copy_off_the_real_state() {
        assert_eq!(
            path_from(Some(r"C:\try".into()), Some(r"C:\Users\me\AppData\Local".into())),
            Some(PathBuf::from(r"C:\try").join("hypertask-state.json"))
        );
        assert_eq!(
            path_from(None, Some(r"C:\Local".into())),
            Some(PathBuf::from(r"C:\Local").join("HyperTask").join("state.json"))
        );
        assert_eq!(path_from(Some("".into()), None), None);
    }

    #[test]
    fn a_window_on_a_screen_is_kept() {
        let w = window(100., 50., 1100., 720.);
        assert_eq!(fit(&w, &screen()), Some(w.rect));
    }

    #[test]
    fn a_window_on_a_screen_that_is_gone_is_dropped() {
        assert_eq!(fit(&window(2500., 100., 1100., 720.), &screen()), None);
        assert_eq!(fit(&window(-3000., 100., 1100., 720.), &screen()), None);
        // below the bottom edge: the title bar can't be reached
        assert_eq!(fit(&window(100., 1200., 1100., 720.), &screen()), None);
        // a second screen to the left brings it back
        let two = vec![Rect { x: -1920., y: 0., w: 1920., h: 1080. }, screen()[0]];
        assert!(fit(&window(-1800., 100., 1100., 720.), &two).is_some());
    }

    #[test]
    fn a_window_with_only_a_sliver_on_screen_is_dropped() {
        assert_eq!(fit(&window(1900., 100., 1100., 720.), &screen()), None);
        assert!(fit(&window(1800., 100., 1100., 720.), &screen()).is_some());
    }

    #[test]
    fn a_small_or_odd_size_is_brought_into_range() {
        let r = fit(&window(100., 100., 100., 100.), &screen()).unwrap();
        assert_eq!((r.w, r.h), (MIN_WIDTH, MIN_HEIGHT));
        assert_eq!(fit(&window(f32::NAN, 0., 800., 600.), &screen()), None);
        assert_eq!(fit(&window(0., 0., 1.0e9, 600.), &screen()), None);
    }

    #[test]
    fn chart_sizes_are_kept_per_card_and_an_old_or_odd_file_gives_medium() {
        use crate::perf::ChartSize;
        // as the window reads them: a card never chosen, or a name it does not know, is medium
        let size = |s: &State, card: &str| {
            s.chart_sizes.as_ref().and_then(|m| m.get(card)).and_then(|k| ChartSize::from_key(k)).unwrap_or_default()
        };
        let mut sizes = std::collections::BTreeMap::new();
        sizes.insert("cpu".to_string(), ChartSize::Large.key().to_string());
        sizes.insert("disk1".to_string(), ChartSize::Small.key().to_string());
        let kept = State::parse(&State { chart_sizes: Some(sizes), ..State::default() }.to_json());
        assert_eq!(size(&kept, "cpu"), ChartSize::Large);
        assert_eq!(size(&kept, "disk1"), ChartSize::Small);
        assert_eq!(size(&kept, "gpu"), ChartSize::Medium, "a card not named is medium");
        // a file written before the field existed
        let old = State::parse(r#"{"page": "performance", "rail_collapsed": true}"#);
        assert_eq!((old.chart_sizes.clone(), size(&old, "cpu"), old.page.as_deref()), (None, ChartSize::Medium, Some("performance")));
        // a size from some other version, and a value of the wrong type: medium, the rest kept
        let odd = State::parse(r#"{"chart_sizes": {"cpu": "huge", "memory": "small"}, "page": "services"}"#);
        assert_eq!((size(&odd, "cpu"), size(&odd, "memory"), odd.page.as_deref()), (ChartSize::Medium, ChartSize::Small, Some("services")));
        let bad = State::parse(r#"{"chart_sizes": ["cpu"], "page": "services"}"#);
        assert_eq!((bad.chart_sizes, bad.page.as_deref()), (None, Some("services")));
    }
}

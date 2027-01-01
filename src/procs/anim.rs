//! Rows that move. When the rows of the table change between two snapshots, each row that is still there slides from
//! where it was to where it is now (the FLIP way: the table has already put it in its new place, and the row is drawn
//! offset by the distance it came, an offset that a spring takes to nothing). A new row fades in with a faint accent
//! wash; a row whose process ended stays a moment as it fades out, and the rows under it close up when it is gone.
//!
//! The order of the rows is a different matter from how they move. A refresh that would reorder rows under a pointer
//! that is busy there (moving, or resting on a selected row) is held: the rows keep their ranks and only their numbers
//! change, and the status bar says so. It is let through once the pointer has been still for 300 ms, and it moves the
//! rows. Choosing a sort moves them at once.
//!
//! What can be decided without a window (what moved, whether a reorder is held, which ghosts go where) is plain
//! functions and a small clock-driven `Animator`, tested below; the table puts the numbers on screen.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

use super::model::{Row, RowKey};
use crate::motion::clock::Clock;
use crate::motion::ease;
use crate::motion::spring::{Motion, Spring};

/// The table's row height (gpui-kit's medium table), the unit of an offset.
pub const ROW_H: f32 = 32.;

/// A refresh may reorder the rows once the pointer has rested this long.
pub const POINTER_IDLE: Duration = Duration::from_millis(300);

/// A reordering refresh: about 240 ms.
pub const REORDER: Spring = Spring::critical(25.0);
/// A sort the user chose, and rows closing up or making room: about 150 ms.
pub const QUICK: Spring = Spring::critical(40.0);
/// A new row's fade, and how long its wash lasts.
const ENTER_FADE: f64 = 0.18;
const WASH_HOLD: f64 = 0.9;
/// How opaque the accent wash starts.
pub const WASH_ALPHA: f32 = 0.12;
/// The wash of a row the user was brought to from somewhere else on the screen: stronger and longer than a new row's,
/// as it has to be found on a page that has only just come back.
const POINT_OUT_HOLD: f64 = 1.8;
const POINT_OUT_ALPHA: f32 = 0.35;
/// A row that left fades out for this long, sliding sideways by `LEAVE_SLIDE` pixels, and is then removed.
const LEAVE: f64 = 0.14;
const LEAVE_SLIDE: f32 = 12.;
/// A slide closer than this to its end (in rows: 0.02 is 0.6 px) is over; chasing the last hair would cost frames.
const SETTLED: f32 = 0.02;

/// A row that is in both lists and changed places.
#[derive(Clone, Debug, PartialEq)]
pub struct Moved {
    pub key: RowKey,
    pub from: usize,
    pub to: usize,
}

impl Moved {
    /// How many rows it is from its new place: the old index minus the new one.
    pub fn delta(&self) -> f32 {
        self.from as f32 - self.to as f32
    }
}

/// What changed between two lists of rows.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub moved: Vec<Moved>,
    /// Rows only the new list has.
    pub entered: Vec<RowKey>,
}

/// What moved from `old` to `new`.
pub fn plan(old: &[RowKey], new: &[RowKey]) -> Plan {
    let before: HashMap<&RowKey, usize> = old.iter().enumerate().map(|(i, k)| (k, i)).collect();
    let mut p = Plan::default();
    for (i, k) in new.iter().enumerate() {
        match before.get(k) {
            Some(&o) if o != i => p.moved.push(Moved { key: k.clone(), from: o, to: i }),
            Some(_) => {}
            None => p.entered.push(k.clone()),
        }
    }
    p
}

/// Whether the rows both lists have come in a different order. A row that appeared or left does not count: it moves
/// nothing it was not already moving.
pub fn survivors_reordered(old: &[RowKey], new: &[RowKey]) -> bool {
    let in_old: HashSet<&RowKey> = old.iter().collect();
    let in_new: HashSet<&RowKey> = new.iter().collect();
    let a = old.iter().filter(|k| in_new.contains(k));
    let b = new.iter().filter(|k| in_old.contains(k));
    !a.eq(b)
}

/// The rank of each row of `order`, to hold the order by (`ViewState::ranks`).
pub fn ranks(order: &[RowKey]) -> HashMap<RowKey, u32> {
    order.iter().enumerate().map(|(i, k)| (k.clone(), i as u32)).collect()
}

/// Whether a refresh may reorder the rows now. A pointer that is not over the table has nothing to be surprised by;
/// one that is must have rested `POINTER_IDLE` and not be on a selected row (the row a user is about to click).
pub fn reorder_allowed(pointer_in_table: bool, idle: Duration, over_selected: bool) -> bool {
    !pointer_in_table || (idle >= POINTER_IDLE && !over_selected)
}

/// Whether a row going from `from` to `to` slides, rather than jumps: only when both places are on screen. A row from
/// or to somewhere off screen would cross a long way for nothing.
pub fn slides(from: usize, to: usize, visible: &Range<usize>) -> bool {
    visible.contains(&from) && visible.contains(&to)
}

/// The new rows with the ghosts of `old` put back where they were: each right after the row that came before it
/// (the first ones at the top). The rows are those in `ghosts` that the new list no longer has.
pub fn with_ghosts(old: &[Row], new: Vec<Row>, ghosts: &HashSet<RowKey>) -> Vec<Row> {
    if ghosts.is_empty() {
        return new;
    }
    let in_new: HashSet<RowKey> = new.iter().map(|r| r.key.clone()).collect();
    let mut after: HashMap<Option<RowKey>, Vec<Row>> = HashMap::new();
    let mut anchor: Option<RowKey> = None;
    for r in old {
        if in_new.contains(&r.key) {
            anchor = Some(r.key.clone());
        } else if ghosts.contains(&r.key) {
            after.entry(anchor.clone()).or_default().push(r.clone());
        }
    }
    let mut out = Vec::with_capacity(new.len() + ghosts.len());
    out.extend(after.remove(&None).unwrap_or_default());
    for r in new {
        let key = Some(r.key.clone());
        out.push(r);
        out.extend(after.remove(&key).unwrap_or_default());
    }
    out
}

/// What the table's frames have to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    /// Nothing moves.
    Idle,
    /// The next frame.
    Frame,
    /// A frame after this long: only a wash is fading, which does not need 60 of them a second.
    After(Duration),
}

/// The clock-driven part: which rows are sliding, entering, leaving. Times are the clock's own seconds
/// (`motion::clock`), so a long stall does not skip a slide.
#[derive(Default)]
pub struct Animator {
    clock: Clock,
    /// The offset of a sliding row from its place, in rows, going to 0.
    moving: HashMap<RowKey, Motion>,
    /// When a new row came.
    entering: HashMap<RowKey, f64>,
    /// The row the user was brought to, and when.
    pointed_out: Option<(RowKey, f64)>,
    /// When a row that ended began to fade out; it is still in the table's rows until then.
    leaving: HashMap<RowKey, f64>,
    /// Rustyfiles' Animations setting allows motion. Without it rows jump, and a new row's wash only holds and drops.
    animate: bool,
}

impl Animator {
    pub fn set_animate(&mut self, animate: bool) {
        self.animate = animate;
        if !animate {
            self.moving.clear();
        }
    }

    pub fn animate(&self) -> bool {
        self.animate
    }

    /// Nothing is moving or fading: a new list of rows starts clean (a search, another view).
    pub fn reset(&mut self) {
        self.moving.clear();
        self.entering.clear();
        self.pointed_out = None;
        self.leaving.clear();
    }

    /// Moves the clock to `at` and drops what has finished. Returns the rows whose fade-out is over: they leave the
    /// table's rows now.
    pub fn tick(&mut self, at: Instant) -> Vec<RowKey> {
        self.clock.tick(at);
        let now = self.clock.now();
        self.moving.retain(|_, m| m.value(now).abs() >= SETTLED || m.velocity(now).abs() >= 0.5);
        self.entering.retain(|_, t| now - *t < WASH_HOLD);
        self.pointed_out.take_if(|(_, t)| now - *t >= POINT_OUT_HOLD);
        let animate = self.animate;
        let gone: Vec<RowKey> =
            self.leaving.iter().filter(|(_, t)| !animate || now - **t >= LEAVE).map(|(k, _)| k.clone()).collect();
        for k in &gone {
            self.leaving.remove(k);
        }
        gone
    }

    /// Starts rows sliding to their new places: `moved` as `plan` gives it. A row already sliding carries its speed.
    pub fn slide(&mut self, moved: &[Moved], spring: Spring) {
        if !self.animate {
            return;
        }
        let now = self.clock.now();
        for m in moved {
            let motion = self.moving.entry(m.key.clone()).or_insert_with(|| Motion::at(spring, 0.0));
            motion.displace(m.delta(), now);
        }
    }

    pub fn enter(&mut self, key: RowKey) {
        self.entering.insert(key, self.clock.now());
    }

    /// Lights up a row the user was brought to. It does not fade in, for it is not new.
    pub fn point_out(&mut self, key: RowKey) {
        self.pointed_out = Some((key, self.clock.now()));
    }

    pub fn leave(&mut self, key: RowKey) {
        if self.animate {
            self.leaving.entry(key).or_insert(self.clock.now());
        }
    }

    pub fn is_leaving(&self, key: &RowKey) -> bool {
        self.leaving.contains_key(key)
    }

    pub fn leaving_keys(&self) -> HashSet<RowKey> {
        self.leaving.keys().cloned().collect()
    }

    /// How far a row is from its place now, in pixels (negative: above it).
    pub fn offset(&self, key: &RowKey) -> f32 {
        self.moving.get(key).map_or(0.0, |m| m.value(self.clock.now()) * ROW_H)
    }

    /// How opaque the wash of the row the user was brought to is now.
    pub fn pointed_out_look(&self, key: &RowKey) -> Option<f32> {
        let (_, since) = self.pointed_out.as_ref().filter(|(k, _)| k == key)?;
        let t = ((self.clock.now() - since) / POINT_OUT_HOLD) as f32;
        let left = if self.animate { 1.0 - ease::smoothstep(t) } else { f32::from(t < 1.0) };
        Some(POINT_OUT_ALPHA * left)
    }

    /// A new row's opacity and the alpha of its wash. With animations off it is shown whole at once, and only the wash
    /// is kept, as full strength for its time and then gone: it still says what is new.
    pub fn entering_look(&self, key: &RowKey) -> Option<(f32, f32)> {
        let t = self.clock.now() - *self.entering.get(key)?;
        if !self.animate {
            return Some((1.0, if t < WASH_HOLD { WASH_ALPHA } else { 0.0 }));
        }
        let opacity = ease::ease_out_cubic((t / ENTER_FADE) as f32);
        let wash = WASH_ALPHA * (1.0 - ease::smoothstep((t / WASH_HOLD) as f32));
        Some((opacity, wash))
    }

    /// A leaving row's opacity and how far it has slid sideways, in pixels.
    pub fn leaving_look(&self, key: &RowKey) -> Option<(f32, f32)> {
        let t = ((self.clock.now() - *self.leaving.get(key)?) / LEAVE) as f32;
        let e = ease::ease_out_cubic(t);
        Some((1.0 - e, LEAVE_SLIDE * e))
    }

    /// What frames are needed now.
    pub fn busy(&self) -> Busy {
        let now = self.clock.now();
        if !self.moving.is_empty() || !self.leaving.is_empty() {
            return Busy::Frame;
        }
        let newest = self.entering.values().copied().fold(f64::MIN, f64::max);
        if self.entering.is_empty() && self.pointed_out.is_none() {
            return Busy::Idle;
        }
        if self.animate && now - newest < ENTER_FADE {
            return Busy::Frame;
        }
        // only a wash is left: a slow one, 30 frames a second show it as well as 60, and with animations off it needs
        // one frame at the end of its hold
        let ends = self.entering.values().map(|t| t + WASH_HOLD).chain(self.pointed_out.iter().map(|(_, t)| t + POINT_OUT_HOLD));
        let first = ends.fold(f64::MAX, f64::min);
        if self.animate {
            Busy::After(Duration::from_millis(33))
        } else {
            Busy::After(Duration::from_secs_f64((first - now).max(0.0)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::model::Kind;
    use crate::snapshot::ProcKey;

    fn k(pid: u32) -> RowKey {
        RowKey::Proc(ProcKey { pid, start_time: 1 })
    }

    fn keys(pids: &[u32]) -> Vec<RowKey> {
        pids.iter().map(|p| k(*p)).collect()
    }

    fn row(pid: u32) -> Row {
        Row {
            key: k(pid),
            name: format!("p{pid}"),
            lname: format!("p{pid}"),
            pid: Some(pid),
            exe: None,
            cpu: 0.0,
            memory: 0,
            io_bps: 0,
            gpu: 0.0,
            net_bps: None,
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

    fn deltas(p: &Plan) -> Vec<(RowKey, f32)> {
        p.moved.iter().map(|m| (m.key.clone(), m.delta())).collect()
    }

    fn rows(pids: &[u32]) -> Vec<Row> {
        pids.iter().map(|p| row(*p)).collect()
    }

    fn pids(rows: &[Row]) -> Vec<u32> {
        rows.iter().map(|r| r.pid.unwrap()).collect()
    }

    #[test]
    fn a_swap_moves_both_rows_by_one() {
        let p = plan(&keys(&[1, 2, 3]), &keys(&[2, 1, 3]));
        assert_eq!(deltas(&p), vec![(k(2), 1.0), (k(1), -1.0)]);
        assert_eq!((p.moved[0].from, p.moved[0].to), (1, 0));
        assert!(p.entered.is_empty());
    }

    #[test]
    fn a_new_row_pushes_the_rows_under_it_down_and_is_itself_entered() {
        let p = plan(&keys(&[1, 2, 3]), &keys(&[1, 9, 2, 3]));
        assert_eq!(p.entered, vec![k(9)]);
        // the rows under it were one row higher: they come from above
        assert_eq!(deltas(&p), vec![(k(2), -1.0), (k(3), -1.0)]);
    }

    #[test]
    fn a_row_taken_out_pulls_the_rows_under_it_up() {
        let p = plan(&keys(&[1, 2, 3]), &keys(&[1, 3]));
        assert_eq!(deltas(&p), vec![(k(3), 1.0)]);
        assert!(p.entered.is_empty());
    }

    #[test]
    fn rows_that_stay_do_not_move() {
        assert_eq!(plan(&keys(&[1, 2]), &keys(&[1, 2])), Plan::default());
        assert_eq!(plan(&[], &[]), Plan::default());
    }

    #[test]
    fn only_survivors_changing_places_is_a_reorder() {
        assert!(survivors_reordered(&keys(&[1, 2, 3]), &keys(&[3, 1, 2])));
        // rows coming and going do not make one
        assert!(!survivors_reordered(&keys(&[1, 2, 3]), &keys(&[1, 9, 3])));
        assert!(!survivors_reordered(&keys(&[1, 2, 3]), &keys(&[1, 2])));
        assert!(!survivors_reordered(&keys(&[]), &keys(&[1, 2])));
        // a row taken out and one put in elsewhere, the survivors in their order
        assert!(!survivors_reordered(&keys(&[1, 2, 3]), &keys(&[9, 1, 3])));
        assert!(survivors_reordered(&keys(&[1, 2, 3]), &keys(&[9, 3, 1])));
    }

    #[test]
    fn ranks_follow_the_order_shown() {
        let r = ranks(&keys(&[5, 3, 9]));
        assert_eq!((r[&k(5)], r[&k(3)], r[&k(9)]), (0, 1, 2));
    }

    #[test]
    fn a_pointer_that_is_busy_over_the_table_holds_the_order() {
        let idle = Duration::from_millis(299);
        assert!(!reorder_allowed(true, idle, false));
        assert!(reorder_allowed(true, POINTER_IDLE, false));
        // at rest on a selected row, the order still holds
        assert!(!reorder_allowed(true, Duration::from_secs(60), true));
        // outside the table there is nothing to surprise
        assert!(reorder_allowed(false, Duration::ZERO, true));
    }

    #[test]
    fn a_row_slides_only_between_two_places_on_screen() {
        let visible = 10..30;
        assert!(slides(12, 15, &visible));
        assert!(slides(10, 29, &visible));
        assert!(!slides(9, 15, &visible), "from above the screen");
        assert!(!slides(12, 30, &visible), "to below it");
        assert!(!slides(500, 3, &visible));
        assert!(!slides(0, 1, &(0..0)));
    }

    #[test]
    fn ghosts_go_back_after_the_row_that_came_before_them() {
        let old = rows(&[1, 2, 3, 4]);
        // 2 and 3 are gone; the new list is 4, 1, 9
        let ghosts: HashSet<RowKey> = keys(&[2, 3]).into_iter().collect();
        let merged = with_ghosts(&old, rows(&[4, 1, 9]), &ghosts);
        assert_eq!(pids(&merged), vec![4, 1, 2, 3, 9]);
    }

    #[test]
    fn a_ghost_at_the_top_stays_at_the_top() {
        let old = rows(&[1, 2]);
        let ghosts: HashSet<RowKey> = keys(&[1]).into_iter().collect();
        assert_eq!(pids(&with_ghosts(&old, rows(&[2, 7]), &ghosts)), vec![1, 2, 7]);
    }

    #[test]
    fn a_ghost_that_is_back_in_the_new_rows_is_not_doubled() {
        let old = rows(&[1, 2]);
        let ghosts: HashSet<RowKey> = keys(&[2]).into_iter().collect();
        assert_eq!(pids(&with_ghosts(&old, rows(&[1, 2]), &ghosts)), vec![1, 2]);
        assert_eq!(pids(&with_ghosts(&old, rows(&[1]), &HashSet::new())), vec![1]);
    }

    #[test]
    fn a_heading_is_just_another_key_to_the_planner() {
        let h = RowKey::Section(Kind::App);
        let p = plan(&[h.clone(), k(1)], &[h.clone(), k(2), k(1)]);
        assert_eq!(p.entered, vec![k(2)]);
        assert_eq!(deltas(&p), vec![(k(1), -1.0)]);
    }

    fn mv(pid: u32, from: usize, to: usize) -> Moved {
        Moved { key: k(pid), from, to }
    }

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn animator(animate: bool) -> (Animator, Instant) {
        let base = Instant::now();
        let mut a = Animator::default();
        a.set_animate(animate);
        a.tick(base);
        (a, base)
    }

    #[test]
    fn a_row_slides_from_where_it_was_to_nothing() {
        let (mut a, base) = animator(true);
        a.slide(&[mv(1, 3, 0)], REORDER);
        // at the start it is three rows away, drawn where it was
        assert!((a.offset(&k(1)) - 3.0 * ROW_H).abs() < 1e-3);
        assert_eq!(a.busy(), Busy::Frame);
        // it comes closer by and by, never passing its place
        let mut last = f32::MAX;
        for ms in (16..=240).step_by(16) {
            a.tick(at(base, ms));
            let off = a.offset(&k(1));
            assert!((0.0..=last).contains(&off), "{ms} ms: {off}");
            last = off;
        }
        // and the animator lets it go once it is done
        for ms in (256..=700).step_by(16) {
            a.tick(at(base, ms));
        }
        assert_eq!((a.offset(&k(1)), a.busy()), (0.0, Busy::Idle));
    }

    #[test]
    fn a_slide_is_as_long_at_any_frame_rate() {
        let run = |step_ms: u64| {
            let (mut a, base) = animator(true);
            a.slide(&[mv(1, 2, 0)], QUICK);
            let mut ms = 0;
            while ms < 100 {
                ms += step_ms;
                a.tick(at(base, ms));
            }
            a.offset(&k(1))
        };
        assert!((run(4) - run(25)).abs() < 0.5, "{} {}", run(4), run(25));
    }

    #[test]
    fn a_row_moved_again_while_sliding_carries_on_from_where_it_is() {
        let (mut a, base) = animator(true);
        a.slide(&[mv(1, 4, 0)], REORDER);
        a.tick(at(base, 50));
        let before = a.offset(&k(1));
        // it is given a new place one row further up: its screen place stays, its offset grows by a row
        a.slide(&[mv(1, 1, 0)], REORDER);
        assert!((a.offset(&k(1)) - (before + ROW_H)).abs() < 1e-3);
    }

    #[test]
    fn with_animations_off_rows_jump() {
        let (mut a, _) = animator(false);
        a.slide(&[mv(1, 3, 0)], REORDER);
        assert_eq!((a.offset(&k(1)), a.busy()), (0.0, Busy::Idle));
        a.leave(k(2));
        assert!(!a.is_leaving(&k(2)), "a row that ended is simply gone");
    }

    #[test]
    fn a_new_row_fades_in_and_its_wash_fades_over_nine_tenths_of_a_second() {
        let (mut a, base) = animator(true);
        a.enter(k(1));
        let (o0, w0) = a.entering_look(&k(1)).unwrap();
        assert_eq!((o0, w0), (0.0, WASH_ALPHA));
        a.tick(at(base, 50));
        a.tick(at(base, 100));
        a.tick(at(base, 150));
        a.tick(at(base, 200));
        let (o, w) = a.entering_look(&k(1)).unwrap();
        assert_eq!(o, 1.0, "opaque after 180 ms");
        assert!(w > 0.0 && w < WASH_ALPHA);
        assert_eq!(a.busy(), Busy::After(Duration::from_millis(33)), "only the wash is left");
        for ms in (250..=1100).step_by(50) {
            a.tick(at(base, ms));
        }
        assert_eq!((a.entering_look(&k(1)), a.busy()), (None, Busy::Idle));
    }

    #[test]
    fn a_row_pointed_out_lights_up_and_the_light_fades() {
        let (mut a, base) = animator(true);
        a.point_out(k(1));
        assert_eq!(a.pointed_out_look(&k(1)), Some(POINT_OUT_ALPHA));
        assert_eq!(a.pointed_out_look(&k(2)), None, "only that row");
        assert_eq!(a.entering_look(&k(1)), None, "it is not a new row: it does not fade in");
        assert_eq!(a.busy(), Busy::After(Duration::from_millis(33)));
        for ms in (0..=2000).step_by(16) {
            a.tick(at(base, ms));
        }
        assert_eq!(a.pointed_out_look(&k(1)), None);
        assert_eq!(a.busy(), Busy::Idle);
        // with animations off it stays as it is until one frame at the end takes it away
        let (mut a, _) = animator(false);
        a.point_out(k(1));
        assert_eq!(a.pointed_out_look(&k(1)), Some(POINT_OUT_ALPHA));
        assert_eq!(a.busy(), Busy::After(Duration::from_secs_f64(POINT_OUT_HOLD)));
    }

    #[test]
    fn with_animations_off_the_wash_holds_and_then_drops() {
        let (mut a, base) = animator(false);
        a.enter(k(1));
        // shown whole at once, the wash at full strength
        assert_eq!(a.entering_look(&k(1)), Some((1.0, WASH_ALPHA)));
        a.tick(at(base, 50));
        a.tick(at(base, 100));
        a.tick(at(base, 150));
        a.tick(at(base, 200));
        a.tick(at(base, 250));
        a.tick(at(base, 300));
        assert_eq!(a.entering_look(&k(1)), Some((1.0, WASH_ALPHA)), "it holds");
        match a.busy() {
            // one frame at its end is all it asks for
            Busy::After(d) => assert!(d > Duration::from_millis(500) && d <= Duration::from_millis(900), "{d:?}"),
            other => panic!("{other:?}"),
        }
        for ms in (350..=1100).step_by(50) {
            a.tick(at(base, ms));
        }
        assert_eq!(a.entering_look(&k(1)), None);
    }

    #[test]
    fn a_row_that_ended_fades_for_140_ms_and_is_then_handed_back() {
        let (mut a, base) = animator(true);
        a.leave(k(7));
        assert!(a.is_leaving(&k(7)));
        let (o, slide) = a.leaving_look(&k(7)).unwrap();
        assert_eq!((o, slide), (1.0, 0.0));
        assert_eq!(a.busy(), Busy::Frame);
        assert!(a.tick(at(base, 50)).is_empty());
        let (o, slide) = a.leaving_look(&k(7)).unwrap();
        assert!(o < 1.0 && o > 0.0 && slide > 0.0 && slide < 12.0, "{o} {slide}");
        a.tick(at(base, 100));
        let gone = a.tick(at(base, 150));
        assert_eq!(gone, vec![k(7)]);
        assert!(!a.is_leaving(&k(7)));
        assert_eq!(a.busy(), Busy::Idle);
    }

    #[test]
    fn a_stall_does_not_skip_a_fade() {
        let (mut a, base) = animator(true);
        a.leave(k(7));
        // a whole second passes with no frame: the clock takes 50 ms of it
        assert!(a.tick(at(base, 1000)).is_empty());
        assert!(a.is_leaving(&k(7)));
        // 50 ms a tick: the fade is over at the third (140 ms)
        a.tick(at(base, 1050));
        assert_eq!(a.tick(at(base, 1100)), vec![k(7)]);
    }

    #[test]
    fn reset_clears_everything() {
        let (mut a, _) = animator(true);
        a.slide(&[mv(1, 3, 0)], REORDER);
        a.enter(k(2));
        a.leave(k(3));
        a.reset();
        assert_eq!((a.offset(&k(1)), a.entering_look(&k(2)), a.leaving_look(&k(3)), a.busy()), (0.0, None, None, Busy::Idle));
    }
}

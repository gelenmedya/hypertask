//! Graphics memory as Task Manager's GPU page shows it: dedicated (the card's own) and shared (system memory the
//! GPU borrows), each used out of its total. The counters are per adapter, so the figures of one adapter are picked
//! here: the one with the most dedicated memory, which is the discrete card on a machine with both kinds.

use crate::snapshot::Snapshot;
use crate::win::hwinfo::{Gpu, Hardware};
use crate::win::pdh::GpuMemory;

const GIB: u64 = 1024 * 1024 * 1024;

/// Dedicated memory counts as full from this share used (percent). A card keeps a little free for the desktop, so
/// it is never at exactly 100.
pub const FULL_PERCENT: u64 = 90;
/// Shared memory in use that is more than the system's own: the compositor and the applications keep about 0.7 GiB
/// of it in use on a card with nothing to do (measured: 0.72 GiB on an RTX 4080 SUPER, Windows 11, idle), so this
/// is twice that, and a spill is a few GiB.
pub const SHARED_FLOOR: u64 = GIB * 3 / 2;
/// An adapter with less dedicated memory than this is an integrated one (Windows reports 128 MB to 512 MB for
/// them) and lives in shared memory by design: it must never be warned about.
pub const MIN_DEDICATED_TOTAL: u64 = GIB;

/// Whether the GPU has run out of its own memory and is using the system's: the dedicated memory is nearly full
/// and the shared memory in use is more than the idle desktop's. All three together, because each alone is normal.
pub fn spills(dedicated_used: u64, dedicated_total: u64, shared_used: u64) -> bool {
    dedicated_total >= MIN_DEDICATED_TOTAL
        && u128::from(dedicated_used) * 100 >= u128::from(dedicated_total) * u128::from(FULL_PERCENT)
        && shared_used >= SHARED_FLOOR
}

/// One adapter's memory now. The totals are `None` until the hardware has been read (and with no adapter that
/// matches the counter): the figures then show what is in use, without a total or a warning.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// The counter's name of the adapter these figures are of, when one adapter was picked; `None` when they are
    /// the sums over all adapters.
    pub adapter: Option<String>,
    pub dedicated: u64,
    pub shared: u64,
    pub dedicated_total: Option<u64>,
    pub shared_total: Option<u64>,
}

impl Usage {
    pub fn of(snap: &Snapshot, hw: Option<&Hardware>) -> Option<Usage> {
        let memory = &snap.devices.gpu_memory;
        if memory.is_empty() {
            return None;
        }
        if let Some((gpu, m)) = hw.and_then(|hw| primary(&hw.gpus, memory)) {
            return Some(Usage {
                adapter: Some(m.adapter.clone()),
                dedicated: m.dedicated,
                shared: m.shared,
                dedicated_total: Some(gpu.dedicated),
                shared_total: Some(gpu.shared),
            });
        }
        Some(Usage {
            adapter: None,
            dedicated: memory.iter().map(|m| m.dedicated).sum(),
            shared: memory.iter().map(|m| m.shared).sum(),
            dedicated_total: None,
            shared_total: None,
        })
    }

    pub fn spills(&self) -> bool {
        self.dedicated_total.is_some_and(|total| spills(self.dedicated, total, self.shared))
    }

    /// Both kinds together, as Task Manager's "GPU Memory" line: used and the two totals added up.
    pub fn all(&self) -> (u64, Option<u64>) {
        (
            self.dedicated.saturating_add(self.shared),
            self.dedicated_total.zip(self.shared_total).map(|(d, s)| d.saturating_add(s)),
        )
    }
}

/// The adapter whose memory is shown: the one with the most dedicated memory (the first of equals), with its
/// counter's figures. `None` when no counter carries an adapter's LUID.
fn primary<'a>(gpus: &'a [Gpu], memory: &'a [GpuMemory]) -> Option<(&'a Gpu, &'a GpuMemory)> {
    let gpu = gpus.iter().fold(None::<&Gpu>, |best, g| match best {
        Some(b) if b.dedicated >= g.dedicated => Some(b),
        _ => Some(g),
    })?;
    memory.iter().find(|m| is_adapter(&gpu.luid, &m.adapter)).map(|m| (gpu, m))
}

/// Whether a counter's instance name is of the adapter with this LUID. The counter's name is the LUID and a physical
/// node, "luid_0x00000000_0x0000d5f1_phys_0", but its hex digits are upper case ("0x000136F6") where the ones
/// formatted from DXGI's LUID are lower case: compared as they are, a card whose LUID has a letter in it (most of
/// them, after a restart) never matched and its totals were never shown.
pub fn is_adapter(luid: &str, counter: &str) -> bool {
    let (luid, counter) = (luid.as_bytes(), counter.as_bytes());
    !luid.is_empty()
        && counter.len() > luid.len()
        && counter[..luid.len()].eq_ignore_ascii_case(luid)
        && counter[luid.len()] == b'_'
}

/// The names of the adapters the counters list now, when they are not the ones in `listed`; `None` while nothing
/// changed. LUIDs are compared, not card names: a card that was off comes back under a new LUID. Some adapters here
/// (an NPU, the software renderer) are never on the hardware's list, so the counters are compared with themselves. No
/// adapter at all is a failed counter pass, not a machine that lost its cards.
pub fn changed_adapters(listed: &[String], memory: &[GpuMemory]) -> Option<Vec<String>> {
    let same = memory.iter().map(|m| &m.adapter).eq(listed);
    (!memory.is_empty() && !same).then(|| memory.iter().map(|m| m.adapter.clone()).collect())
}

/// The hardware with its graphics cards listed again; `None` when the list is the same, or empty: Windows then did
/// not answer, and the cards known so far stay.
pub fn relisted(hw: &Hardware, gpus: Vec<Gpu>) -> Option<Hardware> {
    (!gpus.is_empty() && hw.gpus != gpus).then(|| Hardware { gpus, ..hw.clone() })
}

/// What the GPU tile's lower half shows; a click on it moves to the next one, and the last one is kept between runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TileView {
    /// A bar of the graphics memory in use: the card's own, with the shared memory after it.
    #[default]
    Memory,
    /// A bar of how busy the GPU is.
    Load,
    /// The same figures as text only.
    Text,
}

impl TileView {
    pub const ALL: [TileView; 3] = [TileView::Memory, TileView::Load, TileView::Text];

    /// The name in the saved state.
    pub fn key(self) -> &'static str {
        match self {
            TileView::Memory => "memory",
            TileView::Load => "load",
            TileView::Text => "text",
        }
    }

    /// `None` for a name this version doesn't know (a newer version's, or a damaged file): the default view then.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == key.trim().to_ascii_lowercase())
    }

    /// The view a click moves to: round and round.
    pub fn next(self) -> Self {
        match self {
            TileView::Memory => TileView::Load,
            TileView::Load => TileView::Text,
            TileView::Text => TileView::Memory,
        }
    }
}

/// A bar in two parts, as shares of its width (0 to 1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bar {
    /// The first part, from the left: the card's own memory in use, or the GPU's load.
    pub main: f32,
    /// The second part, right after the first: the shared memory in use.
    pub extra: f32,
}

/// The memory bar: the card's own memory in use, then the shared memory in use after it, on the scale of the card's
/// total. Shared memory is a different pool, so it is drawn after the first part, not inside it; when both together
/// are more than the total the scale grows to hold them, so the bar never runs over. An unknown or zero total
/// draws nothing, and no division by it is made.
pub fn memory_bar(dedicated: u64, dedicated_total: Option<u64>, shared: u64) -> Bar {
    let Some(total) = dedicated_total.filter(|t| *t > 0) else { return Bar::default() };
    let scale = u128::from(total).max(u128::from(dedicated) + u128::from(shared)) as f64;
    Bar { main: (dedicated as f64 / scale) as f32, extra: (shared as f64 / scale) as f32 }
}

/// The load bar: a percent as a share of the width. No figure draws an empty bar.
pub fn load_bar(percent: Option<f32>) -> Bar {
    Bar { main: percent.filter(|p| p.is_finite()).map_or(0.0, |p| (p / 100.0).clamp(0.0, 1.0)), extra: 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISCRETE: u64 = 16 * GIB;

    #[test]
    fn a_card_with_room_left_does_not_spill() {
        // the measured idle desktop: three quarters of the card in use, 0.72 GiB shared
        assert!(!spills(12 * GIB, DISCRETE, GIB * 72 / 100));
        // lots of shared memory in use, but the card still has room: a game that keeps assets in system memory
        assert!(!spills(8 * GIB, DISCRETE, 6 * GIB));
    }

    #[test]
    fn a_full_card_with_only_the_idle_shared_memory_does_not_spill() {
        assert!(!spills(DISCRETE, DISCRETE, GIB * 72 / 100));
        assert!(!spills(DISCRETE, DISCRETE, SHARED_FLOOR - 1));
    }

    #[test]
    fn it_spills_exactly_at_both_thresholds() {
        // ten gibibytes, so that 90 % is a whole number of bytes
        let total = 10 * GIB;
        let ninety = 9 * GIB;
        assert!(spills(ninety, total, SHARED_FLOOR));
        assert!(!spills(ninety - 1, total, SHARED_FLOOR));
        assert!(!spills(ninety, total, SHARED_FLOOR - 1));
        assert!(spills(DISCRETE + GIB, DISCRETE, 4 * GIB), "a counter that overshoots the total is still full");
    }

    #[test]
    fn an_unknown_or_tiny_dedicated_total_never_warns() {
        assert!(!spills(5 * GIB, 0, 8 * GIB));
        assert!(!Usage { dedicated: 5 * GIB, shared: 8 * GIB, ..Usage::default() }.spills());
        // an integrated GPU: 128 MB of its own, always full, and everything else shared
        assert!(!spills(128 * 1024 * 1024, 128 * 1024 * 1024, 8 * GIB));
        assert!(!spills(GIB - 1, GIB - 1, 8 * GIB));
        assert!(spills(GIB, GIB, 8 * GIB), "from a gigabyte of its own a card is a discrete one");
    }

    #[test]
    fn usage_spills_from_its_own_figures() {
        let u = Usage {
            adapter: None,
            dedicated: 15 * GIB,
            shared: 3 * GIB,
            dedicated_total: Some(DISCRETE),
            shared_total: Some(32 * GIB),
        };
        assert!(u.spills());
        assert_eq!(u.all(), (18 * GIB, Some(48 * GIB)));
        assert!(!Usage { shared: GIB, ..u.clone() }.spills());
        assert_eq!(Usage { shared_total: None, ..u }.all().1, None);
    }

    fn gpu(name: &str, luid: &str, dedicated: u64) -> Gpu {
        Gpu { name: name.into(), luid: luid.into(), dedicated, shared: 32 * GIB, driver: None }
    }

    fn mem(adapter: &str, dedicated: u64, shared: u64) -> GpuMemory {
        GpuMemory { adapter: adapter.into(), dedicated, shared }
    }

    #[test]
    fn the_adapter_with_the_most_dedicated_memory_is_picked_by_its_luid() {
        let gpus = [gpu("UHD 770", "luid_0x00000000_0x00015387", GIB / 8), gpu("RTX", "luid_0x00000000_0x00012735", DISCRETE)];
        let memory = [mem("luid_0x00000000_0x00012735_phys_0", 7, 1), mem("luid_0x00000000_0x00015387_phys_0", 2, 3)];
        let (g, m) = primary(&gpus, &memory).unwrap();
        assert_eq!((g.name.as_str(), m.dedicated), ("RTX", 7));
        // an adapter that has no counter, or no LUID: the sums are shown instead
        assert!(primary(&gpus, &[mem("luid_0x00000000_0x0000ffff_phys_0", 1, 1)]).is_none());
        assert!(primary(&[gpu("x", "", GIB)], &[mem("luid__phys_0", 1, 1)]).is_none());
        assert!(primary(&[], &memory).is_none());
        // the counter writes the hex digits in upper case and DXGI's LUID is formatted in lower case
        let gpus = [gpu("RTX", "luid_0x00000000_0x000136f6", DISCRETE)];
        let memory = [mem("luid_0x00000000_0x0001633C_phys_0", 2, 3), mem("luid_0x00000000_0x000136F6_phys_0", 7, 1)];
        assert_eq!(primary(&gpus, &memory).map(|(_, m)| m.dedicated), Some(7));
        assert!(is_adapter("luid_0x00000000_0x000136f6", "LUID_0x00000000_0x000136F6_phys_0"));
        assert!(!is_adapter("luid_0x00000000_0x000136f6", "luid_0x00000000_0x000136f6"), "no node: not a counter's name");
        assert!(!is_adapter("", "_phys_0"));
        // a LUID that is the start of another's is not it
        assert!(primary(&[gpu("x", "luid_0x00000000_0x00012", GIB)], &memory).is_none());
    }

    #[test]
    fn a_card_that_goes_or_comes_back_changes_the_adapters() {
        let (arc, npu) = (mem("luid_0x00000000_0x00011A35_phys_0", 0, 9), mem("luid_0x00000000_0x00011F75_phys_0", 0, 0));
        let rtx = mem("luid_0x00000000_0x01923071_phys_0", 0, 1);
        let both = [arc.clone(), npu.clone(), rtx.clone()];
        let listed = changed_adapters(&[], &both).expect("the first sample");
        assert_eq!(changed_adapters(&listed, &both), None);
        // only the figures moved
        assert_eq!(changed_adapters(&listed, &[arc.clone(), npu.clone(), GpuMemory { dedicated: GIB, ..rtx }]), None);
        // the counters gave nothing this second
        assert_eq!(changed_adapters(&listed, &[]), None);
        // the card is switched off, then comes back with another LUID
        let off = [arc.clone(), npu.clone()];
        let without = changed_adapters(&listed, &off).expect("the card went");
        assert_eq!(changed_adapters(&without, &off), None);
        let back = [arc, npu, mem("luid_0x00000000_0x02353513_phys_0", 0, 1)];
        assert!(changed_adapters(&without, &back).is_some());
        assert!(changed_adapters(&listed, &back).is_some(), "off and on between two samples");
    }

    #[test]
    fn a_new_list_of_cards_replaces_the_old_one_unless_it_is_empty() {
        let (arc, rtx) = (gpu("Arc", "luid_0x00000000_0x00011a35", GIB / 8), gpu("RTX", "luid_0x00000000_0x01923071", DISCRETE));
        let hw = Hardware { gpus: vec![arc.clone(), rtx.clone()], ..Default::default() };
        assert_eq!(relisted(&hw, vec![arc.clone(), rtx.clone()]), None);
        assert_eq!(relisted(&hw, Vec::new()), None);
        assert_eq!(relisted(&hw, vec![arc.clone()]).unwrap().gpus, std::slice::from_ref(&arc));
        // the same card under another LUID
        let back = Gpu { luid: "luid_0x00000000_0x02353513".into(), ..rtx };
        assert_eq!(relisted(&hw, vec![arc.clone(), back.clone()]).unwrap().gpus, [arc, back]);
    }

    #[test]
    fn a_click_goes_through_the_three_views_and_back() {
        let mut v = TileView::default();
        assert_eq!(v, TileView::Memory, "the first start shows the memory bar");
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(v);
            v = v.next();
        }
        assert_eq!(seen, [TileView::Memory, TileView::Load, TileView::Text, TileView::Memory]);
    }

    #[test]
    fn a_view_is_kept_by_its_name_and_an_unknown_name_is_none() {
        for v in TileView::ALL {
            assert_eq!(TileView::from_key(v.key()), Some(v));
        }
        assert_eq!(TileView::from_key(" Load "), Some(TileView::Load));
        assert_eq!(TileView::from_key("sparkline"), None);
        assert_eq!(TileView::from_key(""), None);
    }

    #[test]
    fn the_memory_bar_puts_the_shared_part_after_the_card_s_own() {
        let b = memory_bar(8 * GIB, Some(16 * GIB), 4 * GIB);
        assert_eq!((b.main, b.extra), (0.5, 0.25));
        let b = memory_bar(0, Some(16 * GIB), 0);
        assert_eq!((b.main, b.extra), (0.0, 0.0));
    }

    #[test]
    fn the_memory_bar_never_runs_over_and_never_divides_by_zero() {
        // the card is full and 4 GiB more are shared: the scale holds both, so the parts add up to one
        let b = memory_bar(16 * GIB, Some(16 * GIB), 4 * GIB);
        assert_eq!((b.main, b.extra), (0.8, 0.2));
        // a counter that overshoots the total
        let b = memory_bar(20 * GIB, Some(16 * GIB), 0);
        assert_eq!((b.main, b.extra), (1.0, 0.0));
        assert_eq!(memory_bar(5 * GIB, Some(0), 2 * GIB), Bar::default());
        assert_eq!(memory_bar(5 * GIB, None, 2 * GIB), Bar::default());
        // sums that would overflow stay on the bar
        let b = memory_bar(u64::MAX, Some(1), u64::MAX);
        assert_eq!((b.main, b.extra), (0.5, 0.5));
    }

    #[test]
    fn the_load_bar_is_the_percent_kept_between_empty_and_full() {
        assert_eq!(load_bar(Some(37.0)).main, 0.37);
        assert_eq!(load_bar(Some(250.0)).main, 1.0);
        assert_eq!(load_bar(Some(-3.0)).main, 0.0);
        assert_eq!(load_bar(Some(f32::NAN)).main, 0.0);
        assert_eq!(load_bar(None), Bar::default());
    }
}

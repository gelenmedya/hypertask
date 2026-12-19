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
    // the counter's name is the adapter's LUID and a physical node: "luid_0x00000000_0x0000d5f1_phys_0"
    let prefix = format!("{}_", gpu.luid);
    memory.iter().find(|m| !gpu.luid.is_empty() && m.adapter.starts_with(&prefix)).map(|m| (gpu, m))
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
        // a LUID that is the start of another's is not it
        assert!(primary(&[gpu("x", "luid_0x00000000_0x00012", GIB)], &memory).is_none());
    }
}

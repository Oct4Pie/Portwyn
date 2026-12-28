//! Home-side registry of exported guest windows.
//!
//! Home's main thread registers each stream's binding and `IOSurface` slots and
//! presents ready frames. The VMM reaches the registry over Home's relay: it
//! copies a guest capture buffer into a free slot, then publishes it. A frame
//! naming another stream's resource, an older generation or a busy slot is
//! rejected, so a late copy can never show up in a resized or closed window.

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};

pub const MAX_WINDOW_STREAMS: usize = 32;
pub const MAX_WINDOW_SLOTS: usize = 4;
/// `IOSurface` bytes for exported windows. One 4K-class window's pools fit
/// per stream, and the total stays under a tenth of an 8 GB Mac.
pub const MAX_STREAM_SURFACE_BYTES: u64 = 256 << 20;
pub const MAX_WINDOW_SURFACE_BYTES: u64 = 768 << 20;
/// Pools charged at once, live or draining: bounds the ledger whatever the
/// churn.
pub const MAX_CHARGED_POOLS: usize = 4 * MAX_WINDOW_STREAMS;

/// Upper estimate of one BGRA surface's allocation before it exists:
/// `IOSurface` aligns rows and rounds the allocation to pages.
#[must_use]
pub fn surface_bytes(width: u32, height: u32) -> u64 {
    let row = u64::from(width).saturating_mul(4).saturating_add(255) & !255;
    row.saturating_mul(u64::from(height)).saturating_add(16383) & !16383
}

/// Estimated bytes of `count` surfaces.
#[must_use]
pub fn pool_bytes(width: u32, height: u32, count: usize) -> u64 {
    surface_bytes(width, height).saturating_mul(u64::try_from(count).unwrap_or(u64::MAX))
}

/// A new pool fits beside `in_use`, which still counts any pool it replaces.
#[must_use]
pub fn admits_pool(in_use: u64, pool: u64) -> bool {
    pool <= MAX_STREAM_SURFACE_BYTES
        && in_use
            .checked_add(pool)
            .is_some_and(|total| total <= MAX_WINDOW_SURFACE_BYTES)
}

/// The guest's description of one stream generation, as Home accepted it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBinding {
    pub stream: u32,
    pub generation: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub resources: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowStreamState {
    pub binding: WindowBinding,
    /// This registration's pool. A stream registered again after a helper
    /// restart keeps its guest generation but gets a new pool.
    pub pool: u64,
    pub slots: u8,
    /// Bit per slot that Home is not presenting; none while paused.
    pub free: u32,
    /// The Mac window is minimized or covered: frames aren't wanted.
    #[serde(default)]
    pub paused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadyWindowFrame {
    pub stream: u32,
    pub pool: u64,
    pub slot: u8,
    pub sequence: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowFrameRejection {
    UnknownStream,
    /// The stream was registered again: the pool the VMM holds is retired.
    StalePool,
    WrongResource,
    InvalidSlot,
    SlotBusy,
}

impl WindowFrameRejection {
    /// The VMM's cached pool is gone and must be reloaded.
    #[must_use]
    pub fn retires_pool(self) -> bool {
        matches!(self, Self::UnknownStream | Self::StalePool)
    }
}

impl std::fmt::Display for WindowFrameRejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::UnknownStream => "unknown app window stream",
            Self::StalePool => "retired app window pool",
            Self::WrongResource => "resource is not one of this stream's buffers",
            Self::InvalidSlot => "invalid app window slot",
            Self::SlotBusy => "app window slot is still being presented",
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WindowStreamCounters {
    pub accepted: u64,
    pub unknown_stream: u64,
    pub stale_pool: u64,
    pub wrong_resource: u64,
    pub invalid_slot: u64,
    pub slot_busy: u64,
}

struct Stream<S> {
    binding: WindowBinding,
    pool: u64,
    surfaces: Vec<S>,
    busy: u32,
    paused: bool,
    ready: VecDeque<ReadyWindowFrame>,
}

impl<S> Stream<S> {
    fn free(&self) -> u32 {
        if self.paused {
            return 0;
        }
        let all = u32::try_from(self.surfaces.len())
            .ok()
            .and_then(|slots| 1_u32.checked_shl(slots))
            .map_or(u32::MAX, |bit| bit - 1);
        all & !self.busy
    }
}

/// One pool's surfaces, charged once however many processes hold them,
/// until the last holder lets go.
#[derive(Debug, Clone, Copy)]
struct Charge {
    stream: u32,
    bytes: u64,
    /// Home's window still uses it.
    home: bool,
    /// The VMM imported a slot and hasn't released the pool.
    vmm: bool,
    /// Helper that was sent the display surfaces and hasn't let them go.
    helper: Option<u64>,
    /// Home copies still reading a slot or writing a display surface.
    copies: u32,
}

impl Charge {
    fn held(&self) -> bool {
        self.home || self.vmm || self.helper.is_some() || self.copies > 0
    }
}

pub struct WindowStreams<S> {
    streams: BTreeMap<u32, Stream<S>>,
    ready_wake: Option<fn()>,
    counters: WindowStreamCounters,
    charges: BTreeMap<u64, Charge>,
    charged: u64,
    last_pool: u64,
}

impl<S> Default for WindowStreams<S> {
    fn default() -> Self {
        Self {
            streams: BTreeMap::new(),
            ready_wake: None,
            counters: WindowStreamCounters::default(),
            charges: BTreeMap::new(),
            charged: 0,
            last_pool: 0,
        }
    }
}

impl<S: Clone> WindowStreams<S> {
    /// Make `surfaces` the stream's pool and charge `bytes` for it (copy
    /// slots and the display surfaces Home made with them). Returns the new
    /// pool; the one it replaces stays charged until drained.
    pub fn register(
        &mut self,
        binding: WindowBinding,
        surfaces: Vec<S>,
        bytes: u64,
    ) -> Option<u64> {
        if binding.stream == 0
            || surfaces.is_empty()
            || surfaces.len() > MAX_WINDOW_SLOTS
            || binding.resources.is_empty()
            || !self.has_room(binding.stream)
            || self.charges.len() >= MAX_CHARGED_POOLS
        {
            return None;
        }
        self.last_pool += 1;
        let pool = self.last_pool;
        let stream = binding.stream;
        if let Some(old) = self.streams.insert(
            stream,
            Stream {
                binding,
                pool,
                surfaces,
                busy: 0,
                paused: false,
                ready: VecDeque::new(),
            },
        ) {
            self.update(old.pool, |charge| charge.home = false);
        }
        self.charges.insert(
            pool,
            Charge {
                stream,
                bytes,
                home: true,
                vmm: false,
                helper: None,
                copies: 0,
            },
        );
        self.charged = self.charged.saturating_add(bytes);
        Some(pool)
    }

    /// `register` can take this stream: it is known or the registry has room.
    #[must_use]
    pub fn has_room(&self, stream: u32) -> bool {
        self.streams.contains_key(&stream) || self.streams.len() < MAX_WINDOW_STREAMS
    }

    /// Room for a new pool of `bytes` beside every pool still charged.
    #[must_use]
    pub fn admits(&self, bytes: u64) -> bool {
        self.charges.len() < MAX_CHARGED_POOLS && admits_pool(self.charged, bytes)
    }

    /// Bytes of every live or draining pool.
    #[must_use]
    pub fn charged(&self) -> u64 {
        self.charged
    }

    /// Bytes of pools Home no longer uses that others still hold.
    #[must_use]
    pub fn draining(&self) -> u64 {
        self.charges
            .values()
            .filter(|charge| !charge.home)
            .fold(0, |total, charge| total.saturating_add(charge.bytes))
    }

    /// Home's window let go of `pool`; a later registration is untouched.
    pub fn retire(&mut self, stream: u32, pool: u64) {
        if self
            .streams
            .get(&stream)
            .is_some_and(|entry| entry.pool == pool)
        {
            self.streams.remove(&stream);
            if self.streams.is_empty() {
                self.ready_wake = None;
            }
        }
        self.update(pool, |charge| charge.home = false);
    }

    /// Every registered stream and its pool, for one retire check.
    pub fn pools(&self) -> impl Iterator<Item = (u32, u64)> + '_ {
        self.streams
            .iter()
            .map(|(stream, entry)| (*stream, entry.pool))
    }

    #[must_use]
    pub fn state(&self, stream: u32) -> Option<WindowStreamState> {
        let entry = self.streams.get(&stream)?;
        let slots = u8::try_from(entry.surfaces.len()).ok()?;
        Some(WindowStreamState {
            binding: entry.binding.clone(),
            pool: entry.pool,
            slots,
            free: entry.free(),
            paused: entry.paused,
        })
    }

    /// Hidden windows report no free slot, so the VMM drops their frames
    /// before copying.
    pub fn set_paused(&mut self, stream: u32, pool: u64, paused: bool) {
        if let Some(entry) = self
            .streams
            .get_mut(&stream)
            .filter(|entry| entry.pool == pool)
        {
            entry.paused = paused;
        }
    }

    /// The VMM imports one slot; the pool stays charged until it releases it.
    ///
    /// # Errors
    /// Rejects unknown streams, retired pools and slots outside the pool.
    pub fn acquire(&mut self, stream: u32, pool: u64, slot: u8) -> Result<S, WindowFrameRejection> {
        let surface = self
            .current(stream, pool)?
            .surfaces
            .get(usize::from(slot))
            .cloned()
            .ok_or(WindowFrameRejection::InvalidSlot)?;
        self.update(pool, |charge| charge.vmm = true);
        Ok(surface)
    }

    /// The VMM dropped its last reference to `pool`'s surfaces.
    pub fn vmm_released(&mut self, pool: u64) {
        self.update(pool, |charge| charge.vmm = false);
    }

    /// A new VMM holds nothing an earlier one imported.
    pub fn forget_vmm(&mut self) {
        self.ready_wake = None;
        for charge in self.charges.values_mut() {
            charge.vmm = false;
        }
        self.drop_released();
    }

    /// `helper` was sent `pool`'s display surfaces.
    pub fn helper_holds(&mut self, pool: u64, helper: u64) {
        self.update(pool, |charge| charge.helper = Some(helper));
    }

    /// `helper` let go of `stream`'s pools in `pools`: it showed a newer
    /// one or closed the window.
    pub fn helper_released(&mut self, stream: u32, helper: u64, pools: std::ops::Range<u64>) {
        if pools.is_empty() {
            return;
        }
        for (_, charge) in self.charges.range_mut(pools) {
            if charge.stream == stream && charge.helper == Some(helper) {
                charge.helper = None;
            }
        }
        self.drop_released();
    }

    /// A helper exited: its references died with it.
    pub fn helper_gone(&mut self, helper: u64) {
        for charge in self.charges.values_mut() {
            if charge.helper == Some(helper) {
                charge.helper = None;
            }
        }
        self.drop_released();
    }

    fn drop_released(&mut self) {
        let charged = &mut self.charged;
        self.charges.retain(|_, charge| {
            let held = charge.held();
            if !held {
                *charged = charged.saturating_sub(charge.bytes);
            }
            held
        });
    }

    /// A Home copy reads a slot of `pool` and writes its display surface.
    pub fn copy_started(&mut self, pool: u64) {
        self.update(pool, |charge| {
            charge.copies = charge.copies.saturating_add(1);
        });
    }

    pub fn copy_finished(&mut self, pool: u64) {
        self.update(pool, |charge| {
            charge.copies = charge.copies.saturating_sub(1);
        });
    }

    /// Apply `change` to a charge and drop it once nothing holds it.
    fn update(&mut self, pool: u64, apply: impl FnOnce(&mut Charge)) {
        let Some(charge) = self.charges.get_mut(&pool) else {
            return;
        };
        apply(charge);
        if !charge.held() {
            self.charged = self.charged.saturating_sub(charge.bytes);
            self.charges.remove(&pool);
        }
    }

    /// The VMM finished copying `resource` into `slot`. Returns the free mask.
    ///
    /// # Errors
    /// Rejects frames that don't belong to the stream's current pool.
    pub fn frame_ready(
        &mut self,
        stream: u32,
        pool: u64,
        resource: u32,
        slot: u8,
        sequence: u32,
    ) -> Result<u32, WindowFrameRejection> {
        let result = self.accept(stream, pool, resource, slot, sequence);
        let counter = match result {
            Ok(_) => &mut self.counters.accepted,
            Err(WindowFrameRejection::UnknownStream) => &mut self.counters.unknown_stream,
            Err(WindowFrameRejection::StalePool) => &mut self.counters.stale_pool,
            Err(WindowFrameRejection::WrongResource) => &mut self.counters.wrong_resource,
            Err(WindowFrameRejection::InvalidSlot) => &mut self.counters.invalid_slot,
            Err(WindowFrameRejection::SlotBusy) => &mut self.counters.slot_busy,
        };
        *counter = counter.saturating_add(1);
        result
    }

    fn accept(
        &mut self,
        stream: u32,
        pool: u64,
        resource: u32,
        slot: u8,
        sequence: u32,
    ) -> Result<u32, WindowFrameRejection> {
        self.current(stream, pool)?;
        let entry = self.streams.get_mut(&stream).expect("checked stream");
        if !entry.binding.resources.contains(&resource) {
            return Err(WindowFrameRejection::WrongResource);
        }
        if usize::from(slot) >= entry.surfaces.len() {
            return Err(WindowFrameRejection::InvalidSlot);
        }
        let bit = 1_u32 << slot;
        if entry.busy & bit != 0 {
            return Err(WindowFrameRejection::SlotBusy);
        }
        entry.busy |= bit;
        entry.ready.push_back(ReadyWindowFrame {
            stream,
            pool,
            slot,
            sequence,
        });
        Ok(entry.free())
    }

    /// Arm one notification before slowing the presentation timer. A frame
    /// between the last drain and this check must keep the faster timer.
    #[must_use]
    pub fn arm_ready_wake(&mut self, wake: fn()) -> bool {
        if self
            .streams
            .values()
            .any(|s| !s.paused && !s.ready.is_empty())
        {
            return false;
        }
        self.ready_wake = Some(wake);
        true
    }

    /// Take the callback under the registry lock and invoke it after unlock.
    /// A late copy for a covered window must leave the wake armed.
    pub(crate) fn take_ready_wake(&mut self, stream: u32) -> Option<fn()> {
        if self.ready_wake.is_some() && !self.streams.get(&stream)?.paused {
            return self.ready_wake.take();
        }
        None
    }

    /// Move frames into `ready` in arrival order, reusing its storage. Home
    /// presents the newest of each stream and releases the others.
    pub fn take_ready_into(&mut self, ready: &mut Vec<ReadyWindowFrame>) {
        self.ready_wake = None;
        ready.clear();
        for entry in self.streams.values_mut() {
            ready.extend(entry.ready.drain(..));
        }
    }

    /// Home finished with a slot. Retired pools are ignored.
    pub fn release(&mut self, stream: u32, pool: u64, slot: u8) -> bool {
        let Some(entry) = self.streams.get_mut(&stream) else {
            return false;
        };
        if entry.pool != pool || usize::from(slot) >= entry.surfaces.len() {
            return false;
        }
        let bit = 1_u32 << slot;
        let was_busy = entry.busy & bit != 0;
        entry.busy &= !bit;
        was_busy
    }

    #[must_use]
    pub fn counters(&self) -> WindowStreamCounters {
        self.counters
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    fn current(&self, stream: u32, pool: u64) -> Result<&Stream<S>, WindowFrameRejection> {
        let entry = self
            .streams
            .get(&stream)
            .ok_or(WindowFrameRejection::UnknownStream)?;
        if entry.pool != pool {
            return Err(WindowFrameRejection::StalePool);
        }
        Ok(entry)
    }
}

/// VMM-side choice of the next slot to write: free in Home and not being
/// written locally.
#[must_use]
pub fn next_window_slot(free: u32, writing: u32, slots: u8, after: u8) -> Option<u8> {
    #[allow(clippy::cast_possible_truncation)] // MAX_WINDOW_SLOTS is 4.
    let slots = slots.min(MAX_WINDOW_SLOTS as u8);
    (0..slots)
        .map(|offset| (after.wrapping_add(1).wrapping_add(offset)) % slots.max(1))
        .find(|slot| (free & !writing) & (1_u32 << slot) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(stream: u32, generation: u32, resources: &[u32]) -> WindowBinding {
        WindowBinding {
            stream,
            generation,
            width: 696,
            height: 494,
            stride: 2784,
            format: u32::from_le_bytes(*b"XR24"),
            resources: resources.to_vec(),
        }
    }

    fn ready(streams: &mut WindowStreams<impl Clone>) -> Vec<ReadyWindowFrame> {
        let mut frames = Vec::new();
        streams.take_ready_into(&mut frames);
        frames
    }

    #[test]
    fn wrong_resource_and_retired_pools_are_cancelled() {
        let mut streams = WindowStreams::default();
        let first = streams
            .register(binding(1, 1, &[128, 130]), vec!["a0", "a1", "a2"], 3)
            .unwrap();
        assert_eq!(
            streams.frame_ready(1, first, 736, 0, 1),
            Err(WindowFrameRejection::WrongResource)
        );
        assert_eq!(streams.frame_ready(1, first, 128, 0, 1), Ok(0b110));
        // The guest resized: a new pool replaces the old one, and a copy
        // that finished for the old one can't be shown or reuse a new slot.
        let second = streams
            .register(binding(1, 2, &[140, 142]), vec!["b0", "b1", "b2"], 3)
            .unwrap();
        assert!(second > first);
        assert!(ready(&mut streams).is_empty());
        assert_eq!(
            streams.frame_ready(1, first, 130, 1, 2),
            Err(WindowFrameRejection::StalePool)
        );
        assert_eq!(
            streams.acquire(1, first, 0),
            Err(WindowFrameRejection::StalePool)
        );
        assert!(!streams.release(1, first, 0));
        assert_eq!(streams.acquire(1, second, 2), Ok("b2"));
        assert_eq!(
            streams.acquire(1, second, 3),
            Err(WindowFrameRejection::InvalidSlot)
        );
        assert_eq!(
            streams.frame_ready(1, second, 128, 0, 3),
            Err(WindowFrameRejection::WrongResource)
        );
        assert_eq!(streams.frame_ready(1, second, 142, 2, 3), Ok(0b011));
        let counters = streams.counters();
        assert_eq!(
            (
                counters.accepted,
                counters.wrong_resource,
                counters.stale_pool
            ),
            (2, 2, 1)
        );
        streams.retire(1, second);
        assert_eq!(
            streams.frame_ready(1, second, 142, 0, 4),
            Err(WindowFrameRejection::UnknownStream)
        );
    }

    #[test]
    fn helper_death_mid_copy_then_reopen_keeps_pools_apart() {
        let mut streams = WindowStreams::default();
        // Same guest generation and resources before and after the crash.
        let old = streams
            .register(binding(1, 4, &[10, 11]), vec!["old0", "old1", "old2"], 300)
            .unwrap();
        for slot in 0..3 {
            assert!(streams.acquire(1, old, slot).is_ok());
        }
        // Home presents slot 0 (its blit in flight); the VMM writes slot 1.
        assert_eq!(streams.frame_ready(1, old, 10, 0, 1), Ok(0b110));
        assert_eq!(ready(&mut streams).len(), 1);
        streams.copy_started(old);
        streams.helper_holds(old, 7);
        // The helper dies; Home retires the window and opens it again.
        streams.helper_gone(7);
        streams.retire(1, old);
        let new = streams
            .register(binding(1, 4, &[10, 11]), vec!["new0", "new1", "new2"], 300)
            .unwrap();
        assert_ne!(new, old);
        // The VMM still caches the old pool: its finished copy and the
        // static final frame it carried are refused, not shown undrawn.
        let late = streams.frame_ready(1, old, 11, 1, 2);
        assert_eq!(late, Err(WindowFrameRejection::StalePool));
        assert!(late.unwrap_err().retires_pool());
        assert!(ready(&mut streams).is_empty());
        // Home's old blit completes: it can't free a slot of the new pool.
        assert_eq!(streams.frame_ready(1, new, 10, 0, 3), Ok(0b110));
        assert!(!streams.release(1, old, 0));
        assert_eq!(streams.state(1).unwrap().free, 0b110);
        streams.copy_finished(old);
        // Old surfaces stay charged until the VMM drops them.
        assert_eq!(streams.charged(), 600);
        assert_eq!(streams.draining(), 300);
        streams.vmm_released(old);
        assert_eq!(streams.charged(), 300);
        // The VMM reloads the new pool; the refreshed static frame shows.
        let state = streams.state(1).unwrap();
        assert_eq!(state.pool, new);
        assert_eq!(streams.acquire(1, new, 1), Ok("new1"));
        assert_eq!(streams.frame_ready(1, new, 11, 1, 4), Ok(0b100));
        let frames = ready(&mut streams);
        assert_eq!(
            frames
                .iter()
                .map(|frame| (frame.pool, frame.slot))
                .collect::<Vec<_>>(),
            [(new, 0), (new, 1)]
        );
    }

    #[test]
    fn surfaces_stay_charged_until_every_holder_lets_go() {
        let mut streams = WindowStreams::<u8>::default();
        let mib = 1 << 20;
        let a = streams
            .register(binding(1, 1, &[1]), vec![0], 100 * mib)
            .unwrap();
        streams.helper_holds(a, 3);
        streams.acquire(1, a, 0).unwrap();
        // A resize: the new pool counts beside the old until it drains.
        let b = streams
            .register(binding(1, 2, &[2]), vec![0], 100 * mib)
            .unwrap();
        streams.helper_holds(b, 3);
        assert_eq!(streams.charged(), 200 * mib);
        streams.copy_started(a);
        streams.vmm_released(a);
        // The helper showed pool b: its layer let go of a.
        streams.helper_released(1, 3, 0..b);
        assert_eq!(streams.charged(), 200 * mib);
        streams.copy_finished(a);
        assert_eq!(streams.charged(), 100 * mib);
        // Closing: Home and the helper let go, the VMM still copies.
        streams.acquire(1, b, 0).unwrap();
        streams.retire(1, b);
        streams.helper_released(1, 3, 0..b + 1);
        assert_eq!(streams.charged(), 100 * mib);
        streams.forget_vmm();
        assert_eq!(streams.charged(), 0);
        assert!(streams.admits(256 * mib));
        // Draining pools hold back new ones.
        let c = streams
            .register(binding(2, 1, &[3]), vec![0], 250 * mib)
            .unwrap();
        streams
            .register(binding(3, 1, &[4]), vec![0], 250 * mib)
            .unwrap();
        streams
            .register(binding(4, 1, &[5]), vec![0], 250 * mib)
            .unwrap();
        streams.helper_holds(c, 9);
        streams.retire(2, c);
        assert!(!streams.admits(100 * mib));
        streams.helper_gone(9);
        assert!(streams.admits(100 * mib));
    }

    #[test]
    fn idle_sibling_gets_no_frames_and_slots_turn_over() {
        let mut streams = WindowStreams::default();
        let one = streams
            .register(binding(1, 1, &[10, 11]), vec![0, 1], 1)
            .unwrap();
        streams
            .register(binding(2, 1, &[20, 21]), vec![0, 1], 1)
            .unwrap();
        assert_eq!(streams.frame_ready(1, one, 10, 0, 1), Ok(0b10));
        assert_eq!(streams.frame_ready(1, one, 11, 1, 2), Ok(0b00));
        assert_eq!(
            streams.frame_ready(1, one, 10, 0, 3),
            Err(WindowFrameRejection::SlotBusy)
        );
        let frames = ready(&mut streams);
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|frame| frame.stream == 1));
        assert_eq!(streams.state(2).unwrap().free, 0b11);
        assert!(streams.release(1, one, 0));
        assert!(!streams.release(1, one, 0));
        assert_eq!(streams.state(1).unwrap().free, 0b01);
        assert!(ready(&mut streams).is_empty());
    }

    #[test]
    fn hidden_windows_offer_no_slots() {
        let mut streams = WindowStreams::default();
        let pool = streams
            .register(binding(1, 1, &[10]), vec![0, 1, 2], 1)
            .unwrap();
        streams.set_paused(1, pool, true);
        assert_eq!(
            streams.state(1).map(|state| (state.free, state.paused)),
            Some((0, true))
        );
        // A copy the VMM started before it learned is still taken.
        assert_eq!(streams.frame_ready(1, pool, 10, 0, 1), Ok(0));
        // A stale pause can't touch a replacement pool.
        let next = streams
            .register(binding(1, 2, &[10]), vec![0, 1, 2], 1)
            .unwrap();
        streams.set_paused(1, pool, true);
        assert_eq!(streams.state(1).map(|state| state.free), Some(0b111));
        streams.set_paused(1, next, true);
        streams.set_paused(1, next, false);
        assert_eq!(streams.state(1).map(|state| state.free), Some(0b111));
    }

    #[test]
    fn registration_is_bounded() {
        let mut streams = WindowStreams::default();
        assert!(streams.register(binding(0, 1, &[1]), vec![0], 1).is_none());
        assert!(streams.register(binding(1, 1, &[]), vec![0], 1).is_none());
        assert!(
            streams
                .register(binding(1, 1, &[1]), Vec::new(), 1)
                .is_none()
        );
        assert!(
            streams
                .register(binding(1, 1, &[1]), vec![0; MAX_WINDOW_SLOTS + 1], 1)
                .is_none()
        );
        for stream in 1..=u32::try_from(MAX_WINDOW_STREAMS).unwrap() {
            assert!(
                streams
                    .register(binding(stream, 1, &[stream]), vec![0], 1)
                    .is_some()
            );
        }
        assert!(!streams.has_room(999));
        assert!(
            streams
                .register(binding(999, 1, &[1]), vec![0], 1)
                .is_none()
        );
        assert!(streams.has_room(1));
        assert!(streams.register(binding(1, 2, &[1]), vec![0], 1).is_some());
    }

    #[test]
    fn draining_pools_are_capped_and_resizes_do_not_grow_the_ledger() {
        let mut streams = WindowStreams::default();
        // Pools the VMM still holds count toward the cap.
        let mut pool = 0;
        while let Some(next) = streams.register(binding(1, 1, &[1]), vec![0], 1) {
            streams.acquire(1, next, 0).unwrap();
            pool = next;
        }
        assert_eq!(pool, u64::try_from(MAX_CHARGED_POOLS).unwrap());
        assert!(!streams.admits(1));
        streams.forget_vmm();
        // Without other holders, a thousand resizes leave one charge.
        for generation in 0..1000 {
            streams
                .register(binding(1, generation, &[1]), vec![0], 1)
                .unwrap();
        }
        assert_eq!(streams.charged(), 1);
    }

    #[test]
    fn surface_estimates_cover_alignment() {
        // Six 4K surfaces fit a stream; six 5K ones don't.
        let uhd = pool_bytes(3840, 2160, 6);
        assert_eq!(uhd, 3840 * 2160 * 4 * 6);
        assert!(admits_pool(0, uhd));
        assert!(!admits_pool(0, pool_bytes(5120, 2880, 6)));
        assert!(!admits_pool(0, pool_bytes(8192, 8192, 6)));
        // A 1470-px row is padded and the allocation rounded to pages.
        assert_eq!(surface_bytes(1470, 1), 16384);
        assert_eq!(surface_bytes(1470, 100), 589_824);
        assert!(surface_bytes(1470, 100) > 1470 * 4 * 100);
        // Resizing three 4K windows needs old and new pools at once.
        assert!(admits_pool(3 * uhd, uhd));
        assert!(!admits_pool(4 * uhd, uhd));
        assert!(!admits_pool(u64::MAX, 1));
        assert_eq!(pool_bytes(u32::MAX, u32::MAX, usize::MAX), u64::MAX);
    }

    #[test]
    fn slot_choice_skips_busy_and_written_slots() {
        assert_eq!(next_window_slot(0b111, 0, 3, 0), Some(1));
        assert_eq!(next_window_slot(0b101, 0b100, 3, 0), Some(0));
        assert_eq!(next_window_slot(0b011, 0b011, 3, 2), None);
        assert_eq!(next_window_slot(0, 0, 0, 0), None);
    }
}

//! A boot-time quality choice, never a launch admission check or a live resizer.

use crate::settings_resources::HostResources;
use portwyn_core::{AppPreferences, ResizePolicy, RetinaScale};

/// A single host sample, before starting the guest; kept out of saved settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrebootMemory {
    pub(crate) reclaimable_mib: Option<u64>,
    pub(crate) pressure: Option<bool>,
}

impl PrebootMemory {
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn sample() -> Self {
        Self {
            reclaimable_mib: reclaimable_mib(),
            pressure: crate::community_insights::memory_pressure(),
        }
    }
}

// An optimistic ceiling, not a guarantee of immediately available bytes. Do not count
// wired, compressed or anonymous inactive pages. XNU includes speculative pages in free
// *and* file-backed counts. No shell, sampling timer, or per-frame/per-window polling.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // Darwin Mach ABI bindings in the project's pinned libc.
fn reclaimable_mib() -> Option<u64> {
    unsafe extern "C" {
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }
    let mut stats = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: correctly sized and aligned writable output, the kernel bounds its write
    // by count. Balance this call's send right even if the query fails.
    let (kernel_result, page_bytes) = unsafe {
        let host = libc::mach_host_self();
        let kernel_result = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            stats.as_mut_ptr().cast(),
            &raw mut count,
        );
        mach_port_deallocate(libc::mach_task_self(), host);
        (kernel_result, libc::sysconf(libc::_SC_PAGESIZE))
    };
    let required = std::mem::offset_of!(libc::vm_statistics64, external_page_count)
        + size_of::<libc::natural_t>();
    if kernel_result != libc::KERN_SUCCESS
        || count as usize * size_of::<libc::integer_t>() < required
        || page_bytes <= 0
    {
        return None;
    }
    // SAFETY: zero-initialized C integers; the fields used are covered by the returned count.
    let stats = unsafe { stats.assume_init() };
    let pages = u64::from(stats.free_count.saturating_sub(stats.speculative_count))
        + u64::from(stats.external_page_count);
    pages
        .checked_mul(u64::try_from(page_bytes).ok()?)
        .map(|bytes| bytes >> 20)
}

pub(crate) fn resolve(
    host: HostResources,
    prefs: &AppPreferences,
    backing: f64,
    screen_points: (u32, u32),
    memory: PrebootMemory,
) -> RetinaScale {
    let display = &prefs.display;
    let native = RetinaScale::for_backing_scale(backing);
    if let Some(explicit) = display.retina_scale {
        return explicit;
    }
    // Fixed resolution already specifies the guest pixel count; never reinterpret it.
    if native == RetinaScale::Standard || display.resize_policy == ResizePolicy::Fixed {
        return native;
    }
    let Some(reclaimable) = memory.reclaimable_mib else {
        return RetinaScale::Standard;
    };
    if memory.pressure == Some(true) {
        return RetinaScale::Standard;
    }

    // Leave room for the configured VM and the existing default game's graphics floor
    // (or its smaller explicit graphics allocation). This is a projection, not a demand.
    let game = u64::from(
        host.effective_graphics_memory_mib(prefs.vm.memory_mib, prefs.vm.graphics_memory_mib),
    )
    .min(crate::settings_resources::MIN_AUTOMATIC_GRAPHICS_MIB);
    let spare_mib = reclaimable
        .min(host.memory_mib.saturating_sub(host.macos_reserve_mib()))
        .saturating_sub(u64::from(prefs.vm.memory_mib))
        .saturating_sub(game);
    let (w, h) = (u64::from(display.width), u64::from(display.height));
    let (sw, sh) = (u64::from(screen_points.0), u64::from(screen_points.1));
    // Home preallocates three full-screen BGRA surfaces. Add one guest scanout at
    // the requested window size. This lower-bound cost omits game render targets and
    // backing-store overhead. Budget at most 1/8 of spare headroom for this optional
    // upgrade; the rest stays for uncounted allocations, other apps and gameplay.
    let pool_pixels =
        |scale: u64| w.max((sw * scale).min(16_384)) * h.max((sh * scale).min(16_384));
    let extra_bytes = 4 * (3 * (pool_pixels(2) - pool_pixels(1)) + 3 * w * h);
    if extra_bytes <= spare_mib.saturating_mul(1 << 20) / 8 {
        native
    } else {
        RetinaScale::Standard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: HostResources = HostResources {
        memory_mib: 8192,
        gpu_working_set_mib: 5461,
        cores: 8,
        drive_gib: 0,
        display_pixels: None,
    };
    const POINTS: (u32, u32) = (1470, 956);
    fn memory(mib: u64) -> PrebootMemory {
        PrebootMemory {
            reclaimable_mib: Some(mib),
            pressure: Some(false),
        }
    }
    fn preferences() -> AppPreferences {
        let mut prefs = AppPreferences::default();
        prefs.vm.memory_mib = 2048;
        (prefs.display.width, prefs.display.height) = (1280, 720);
        prefs.display.resize_policy = ResizePolicy::FollowWindow;
        prefs
    }
    #[test]
    fn same_hardware_and_screen_adapt_to_headroom_before_a_pressure_warning() {
        let p = preferences();
        // M2 preboot sample, not an estimate inferred from its model name or VM pressure level.
        let sampled = ((66_524_u64 - 17_391 + 153_151) * 16_384) >> 20;
        assert_eq!(
            resolve(BASE, &p, 2., POINTS, memory(sampled)),
            RetinaScale::Standard
        );
        assert_eq!(
            resolve(BASE, &p, 2., POINTS, memory(5600)),
            RetinaScale::Retina
        );
        let max = HostResources {
            memory_mib: 65_536,
            gpu_working_set_mib: 49_152,
            cores: 16,
            ..BASE
        };
        assert_eq!(
            resolve(max, &p, 2., POINTS, memory(sampled)),
            RetinaScale::Standard
        );
        assert_eq!(
            resolve(max, &p, 2., POINTS, memory(27_000)),
            RetinaScale::Retina
        );
        assert_eq!(p.display.retina_scale, None);
    }
    #[test]
    fn actual_pixel_cost_guest_reservation_and_backing_factor_matter() {
        let p = preferences();
        let m = memory(5200);
        assert_eq!(resolve(BASE, &p, 3., POINTS, m), RetinaScale::Retina);
        assert_eq!(
            resolve(BASE, &p, 3., (5120, 2880), m),
            RetinaScale::Standard
        );
        assert_eq!(resolve(BASE, &p, 1.5, POINTS, m), RetinaScale::Standard);
        assert_eq!(resolve(BASE, &p, 1., POINTS, m), RetinaScale::Standard);
        let mut larger_guest = p;
        larger_guest.vm.memory_mib = 4096;
        assert_eq!(
            resolve(BASE, &larger_guest, 2., POINTS, m),
            RetinaScale::Standard
        );
    }
    #[test]
    fn explicit_choices_and_fixed_resolution_skip_all_adaptation() {
        let mut p = preferences();
        let warning = PrebootMemory {
            pressure: Some(true),
            ..memory(50_000)
        };
        for m in [warning, PrebootMemory::default()] {
            p.display.resize_policy = ResizePolicy::FollowWindow;
            p.display.retina_scale = None;
            assert_eq!(resolve(BASE, &p, 2., POINTS, m), RetinaScale::Standard);
            p.display.resize_policy = ResizePolicy::Fixed;
            assert_eq!(resolve(BASE, &p, 2., POINTS, m), RetinaScale::Retina);
            assert_eq!(resolve(BASE, &p, 1., POINTS, m), RetinaScale::Standard);
            for policy in [ResizePolicy::Fixed, ResizePolicy::FollowWindow] {
                p.display.resize_policy = policy;
                for explicit in [RetinaScale::Standard, RetinaScale::Retina] {
                    p.display.retina_scale = Some(explicit);
                    for backing in [1., 2., 3.] {
                        assert_eq!(resolve(BASE, &p, backing, POINTS, m), explicit);
                    }
                }
            }
        }
    }
}

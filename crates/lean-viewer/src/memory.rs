//! The viewer's RAM budget. There is no new manager; the `lean-resources` policy is set up with the
//! real memory provider. The GPU budget is separate (`gpu_budget_mib`).
//!
//! Auto: the hard limit is 25% of physical memory (at most 16 GiB). The soft target shrinks with
//! the narrower of available physical memory and commit headroom, and with the pressure level; it
//! never goes below the old fixed budget (384 MiB). A new volume is admitted only inside the soft
//! target; an open image is not affected. `--memory-mib N` is an UPPER limit only (384 gives the
//! old behavior).

use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use lean_resources::{
    ByteCount, MemoryProvider, PressureLevel, PressureSampler, ResourceManager, ResourcePolicy,
};
use lean_series_volume::VolumeProvider;

/// The previous fixed budget: the lower bound of the main viewer even under pressure.
const BASELINE_MIB: u32 = 384;
const SAMPLE_EVERY: Duration = Duration::from_secs(1);

pub fn policy(limit_mib: Option<u32>) -> ResourcePolicy {
    let default = ResourcePolicy::default();
    let cap = limit_mib.map_or(default.hard_cap, ByteCount::mib);
    let floor = ByteCount::mib(BASELINE_MIB).min(cap);
    ResourcePolicy {
        hard_floor: floor,
        hard_cap: cap,
        soft_floor: floor,
        fallback_hard: ByteCount::mib(512).min(cap),
        fallback_soft: floor,
        ..default
    }
}

/// The manager comes ready with a first sample (the first open does not have to wait).
pub fn manager(limit_mib: Option<u32>, provider: Arc<dyn MemoryProvider>) -> Arc<ResourceManager> {
    let manager = ResourceManager::from_provider(policy(limit_mib), provider);
    manager.update_pressure(Duration::ZERO);
    manager
}

/// Background sampling. While pressure is high, a cached volume that nobody holds open is released;
/// the 2D cache is shrunk by its own engine to the new target. There are no system calls or large
/// frees on the UI thread.
pub fn sampler(
    manager: Arc<ResourceManager>,
    volumes: Arc<OnceLock<Weak<VolumeProvider>>>,
) -> PressureSampler {
    PressureSampler::spawn_with(manager, SAMPLE_EVERY, move |update| {
        if update.limits.pressure >= PressureLevel::High
            && let Some(provider) = volumes.get().and_then(Weak::upgrade)
        {
            provider.trim_unused();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lean_resources::{MemorySnapshot, MockProvider, ProviderError};

    fn snapshot(total_gib: u32, available_gib: u32) -> MemorySnapshot {
        MemorySnapshot::new(ByteCount::gib(total_gib), ByteCount::gib(available_gib))
    }

    fn soft(m: &ResourceManager) -> u64 {
        m.effective_limits().soft_target.as_bytes() >> 20
    }

    fn hard(m: &ResourceManager) -> u64 {
        m.effective_limits().hard_limit.as_bytes() >> 20
    }

    #[test]
    fn auto_scales_with_physical_memory() {
        // (total GiB, expected hard limit MiB)
        for (total, want) in [(4, 1024), (8, 2048), (16, 4096), (32, 8192), (64, 16384)] {
            let mock = Arc::new(MockProvider::new(snapshot(total, total * 3 / 4)));
            let m = manager(None, mock);
            assert_eq!(hard(&m), want, "{total} GiB");
            assert!(
                soft(&m) >= 384 && soft(&m) <= want,
                "{total} GiB: {}",
                soft(&m)
            );
        }
        let m = manager(None, Arc::new(MockProvider::new(snapshot(32, 24))));
        assert!(soft(&m) > 1100, "a 1000 MiB volume must fit: {}", soft(&m));
    }

    #[test]
    fn an_explicit_limit_is_only_a_ceiling() {
        for total in [4, 32, 64] {
            let m = manager(
                Some(384),
                Arc::new(MockProvider::new(snapshot(total, total / 2))),
            );
            assert_eq!((hard(&m), soft(&m)), (384, 384), "{total} GiB");
        }
        let m = manager(Some(100_000), Arc::new(MockProvider::new(snapshot(8, 6))));
        assert_eq!(hard(&m), 2048, "an explicit limit does not enlarge Auto");
    }

    #[test]
    fn pressure_and_short_commit_shrink_the_target_but_not_below_the_old_budget() {
        let normal = manager(None, Arc::new(MockProvider::new(snapshot(32, 24))));
        let high = manager(
            None,
            Arc::new(MockProvider::new(snapshot(32, 24).with_load(86))),
        );
        let critical = manager(
            None,
            Arc::new(MockProvider::new(snapshot(32, 24).with_load(95))),
        );
        assert!(soft(&high) < soft(&normal) && soft(&critical) < soft(&high));
        assert_eq!(hard(&critical), 8192, "the hard limit does not change");

        let mut short = snapshot(32, 24);
        short.commit_available = Some(ByteCount::gib(4));
        let m = manager(None, Arc::new(MockProvider::new(short)));
        assert!(
            soft(&m) < 1000,
            "with a tight commit limit, 1000 MiB is rejected: {}",
            soft(&m)
        );

        let mut none = snapshot(32, 1);
        none.commit_available = Some(ByteCount::ZERO);
        let m = manager(None, Arc::new(MockProvider::new(none)));
        assert_eq!(soft(&m), 384);
    }

    #[test]
    fn a_missing_or_failing_provider_falls_back_to_a_small_budget() {
        let m = manager(None, Arc::new(MockProvider::unavailable()));
        assert_eq!((hard(&m), soft(&m)), (512, 384));
        assert!(!m.effective_limits().provider_available);
        let m = manager(Some(256), Arc::new(MockProvider::unavailable()));
        assert_eq!((hard(&m), soft(&m)), (256, 256));

        let mock = Arc::new(MockProvider::new(snapshot(32, 24)));
        let m = manager(None, mock.clone());
        mock.fail(ProviderError::Failed);
        m.update_pressure(Duration::from_secs(1));
        assert_eq!(soft(&m), 384);
    }

    #[test]
    fn recovery_is_gradual() {
        let mock = Arc::new(MockProvider::new(snapshot(32, 24)));
        let m = manager(None, mock.clone());
        let full = soft(&m);
        mock.set(snapshot(32, 24).with_load(95));
        m.update_pressure(Duration::from_secs(1));
        let low = soft(&m);
        assert!(low < full);
        mock.set(snapshot(32, 24));
        m.update_pressure(Duration::from_secs(2));
        assert_eq!(
            soft(&m),
            low,
            "a single healthy sample does not open it back up"
        );
        for s in 3..60 {
            m.update_pressure(Duration::from_secs(s));
        }
        assert_eq!(soft(&m), full);
    }
}

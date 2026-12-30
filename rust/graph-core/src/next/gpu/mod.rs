//! Per-batch accelerator policy for the family engine. No graph identity
//! changes with the device. A declined batch always takes the CPU path.
#[cfg(metal_gpu)]
pub(crate) mod bind;
pub(crate) mod extract;
#[cfg(metal_gpu)]
pub(crate) mod frontend;
pub(crate) mod resolution;

use std::sync::{
    atomic::{AtomicUsize, Ordering::Relaxed},
    LazyLock,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Cpu,
    Auto,
    Metal,
}

impl Mode {
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("metal") => Self::Metal,
            None | Some("auto") => Self::Auto,
            _ => Self::Cpu,
        }
    }
    #[cfg(any(metal_gpu, test))]
    fn eligible(self, units: usize, threshold: usize) -> bool {
        units != 0 && (self == Self::Metal || self == Self::Auto && units >= threshold)
    }
}

static MODE: LazyLock<Mode> =
    LazyLock::new(|| Mode::parse(std::env::var("ENTIRE_GRAPH_GPU").ok().as_deref()));

#[cfg(metal_gpu)]
fn available() -> bool {
    unsafe extern "C" {
        fn graph_metal_available() -> bool;
    }
    // SAFETY: a parameterless query with no caller-owned memory.
    static READY: LazyLock<bool> = LazyLock::new(|| unsafe { graph_metal_available() });
    *READY
}

#[cfg(all(test, not(metal_gpu)))]
fn available() -> bool {
    false
}

#[cfg(any(metal_gpu, test))]
pub(crate) fn enabled() -> bool {
    *MODE != Mode::Cpu && available()
}

#[cfg(any(metal_gpu, test))]
pub(crate) fn select(units: usize, threshold: usize) -> bool {
    MODE.eligible(units, threshold) && enabled()
}

static EXTRACTION: AtomicUsize = AtomicUsize::new(0);
static CONSUMED: AtomicUsize = AtomicUsize::new(0);
static RESOLUTION: AtomicUsize = AtomicUsize::new(0);

#[cfg(metal_gpu)]
pub(crate) fn record_consumed() {
    CONSUMED.fetch_add(1, Relaxed);
}

#[cfg(metal_gpu)]
pub(crate) fn record_extract(units: usize) {
    EXTRACTION.fetch_add(units, Relaxed);
}

#[cfg(metal_gpu)]
pub(crate) fn record_resolve(units: usize) {
    RESOLUTION.fetch_add(units, Relaxed);
}

pub(crate) fn report() {
    if std::env::var_os("ENTIRE_GRAPH_GPU_TRACE").is_some() {
        eprintln!(
            "graph-gpu mode={:?} compiled={} extraction={} consumed={} resolution={}",
            *MODE,
            cfg!(metal_gpu),
            EXTRACTION.load(Relaxed),
            CONSUMED.load(Relaxed),
            RESOLUTION.load(Relaxed)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_policy_obeys_threshold_and_cpu_override() {
        assert_eq!(Mode::parse(None), Mode::Auto);
        assert_eq!(Mode::parse(Some("invalid")), Mode::Cpu);
        assert!(!Mode::Cpu.eligible(usize::MAX, 1));
        assert!(!Mode::Auto.eligible(63, 64));
        assert!(Mode::Auto.eligible(64, 64));
        assert!(!Mode::Metal.eligible(0, 1));
        assert!(Mode::Metal.eligible(1, 64));
        #[cfg(not(metal_gpu))]
        assert!(!select(usize::MAX, 1));
    }
}

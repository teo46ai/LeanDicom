//! Backend selection and fallback order (device-independent, deterministic).
use std::time::{Duration, Instant};

use crate::GpuError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Dx12,
    Vulkan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendChoice {
    /// DX12, then Vulkan, then the CPU.
    Auto,
    /// Only this backend; a failure is NOT covered by another backend.
    Only(Backend),
    Cpu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub backend: Backend,
    /// Key of the adapter that was tried; `None` if the list could not be obtained at all.
    pub adapter: Option<String>,
    pub error: Option<GpuError>,
}

/// `device == None` means the CPU path; `attempts` stores the result of each attempt.
#[derive(Debug)]
pub struct Selection<T> {
    pub device: Option<(Backend, T)>,
    pub attempts: Vec<Attempt>,
    /// The selected adapter (`select_adapters`); on failure it is given to `Quarantine`.
    pub adapter: Option<AdapterId>,
}

impl<T> Selection<T> {
    /// A forced GPU backend was requested and could not be opened.
    pub fn forced_failed(&self, choice: BackendChoice) -> bool {
        matches!(choice, BackendChoice::Only(_)) && self.device.is_none()
    }
}

pub fn select<T>(
    choice: BackendChoice,
    mut connect: impl FnMut(Backend) -> Result<T, GpuError>,
) -> Selection<T> {
    let order: &[Backend] = match choice {
        BackendChoice::Auto => &[Backend::Dx12, Backend::Vulkan],
        BackendChoice::Only(Backend::Dx12) => &[Backend::Dx12],
        BackendChoice::Only(Backend::Vulkan) => &[Backend::Vulkan],
        BackendChoice::Cpu => &[],
    };
    let mut attempts = Vec::new();
    for &backend in order {
        match connect(backend) {
            Ok(d) => {
                attempts.push(Attempt {
                    backend,
                    adapter: None,
                    error: None,
                });
                return Selection {
                    device: Some((backend, d)),
                    attempts,
                    adapter: None,
                };
            }
            Err(e) => attempts.push(Attempt {
                backend,
                adapter: None,
                error: Some(e),
            }),
        }
    }
    Selection {
        device: None,
        attempts,
        adapter: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Discrete,
    Integrated,
    Virtual,
    Other,
    Software,
}

/// Backend + adapter. Two cards with the same name carry different keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterId {
    pub backend: Backend,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: AdapterId,
    pub kind: DeviceKind,
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Integrated GPU first.
    pub low_power: bool,
    pub allow_software: bool,
    /// Maximum opening attempts per backend.
    pub max_trials: usize,
    /// After this time no new candidate is opened (an ongoing driver call CANNOT BE INTERRUPTED).
    pub time_budget: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            low_power: false,
            allow_software: false,
            max_trials: 4,
            time_budget: Duration::from_secs(15),
        }
    }
}

/// Adapter/backend pairs that faulted during the session.
#[derive(Debug, Default, Clone)]
pub struct Quarantine(Vec<AdapterId>);

impl Quarantine {
    /// Records only device faults (`GpuError::is_device_fault`).
    pub fn record(&mut self, id: &AdapterId, error: &GpuError) -> bool {
        let fault = error.is_device_fault();
        if fault && !self.contains(id) {
            self.0.push(id.clone());
        }
        fault
    }

    pub fn contains(&self, id: &AdapterId) -> bool {
        self.0.contains(id)
    }
}

pub trait AdapterSource {
    type Device;
    fn list(&mut self, backend: Backend) -> Result<Vec<Candidate>, GpuError>;
    /// Opens AND verifies; `Ok` is returned only for a usable device.
    fn open(&mut self, candidate: &Candidate) -> Result<Self::Device, GpuError>;
}

/// Backend order is the same as `select`; on each backend the candidates are tried ONE BY ONE in
/// power-preference order (system order for ties). Each candidate is opened at most once, and each
/// failure is recorded.
pub fn select_adapters<S: AdapterSource>(
    choice: BackendChoice,
    policy: &Policy,
    quarantine: &Quarantine,
    source: &mut S,
) -> Selection<S::Device> {
    let order: &[Backend] = match choice {
        BackendChoice::Auto => &[Backend::Dx12, Backend::Vulkan],
        BackendChoice::Only(Backend::Dx12) => &[Backend::Dx12],
        BackendChoice::Only(Backend::Vulkan) => &[Backend::Vulkan],
        BackendChoice::Cpu => &[],
    };
    let rank = |kind| match kind {
        DeviceKind::Discrete => usize::from(policy.low_power),
        DeviceKind::Integrated => usize::from(!policy.low_power),
        DeviceKind::Virtual => 2,
        DeviceKind::Other => 3,
        DeviceKind::Software => 4,
    };
    let start = Instant::now();
    let mut attempts = Vec::new();
    let mut tried: Vec<AdapterId> = Vec::new();
    for &backend in order {
        let mut note = |adapter: Option<&AdapterId>, error| {
            attempts.push(Attempt {
                backend,
                adapter: adapter.map(|a| a.key.clone()),
                error,
            });
        };
        let mut found = match source.list(backend) {
            Ok(found) if !found.is_empty() => found,
            Ok(_) => {
                // wgpu cannot tell a missing driver/loader from the absence of a device.
                note(
                    None,
                    Some(GpuError::NoAdapter("no adapter or driver".into())),
                );
                continue;
            }
            Err(e) => {
                note(None, Some(e));
                continue;
            }
        };
        found.sort_by_key(|c| rank(c.kind));
        let mut trials = 0;
        for c in &found {
            if tried.contains(&c.id) {
                continue;
            }
            tried.push(c.id.clone());
            let skip = if quarantine.contains(&c.id) {
                Some(GpuError::Quarantined)
            } else if c.kind == DeviceKind::Software && !policy.allow_software {
                Some(GpuError::SoftwareAdapter(c.id.key.clone()))
            } else if trials >= policy.max_trials || start.elapsed() >= policy.time_budget {
                Some(GpuError::Timeout)
            } else {
                None
            };
            if let Some(e) = skip {
                note(Some(&c.id), Some(e));
                continue;
            }
            trials += 1;
            match source.open(c) {
                Ok(device) => {
                    note(Some(&c.id), None);
                    return Selection {
                        device: Some((backend, device)),
                        attempts,
                        adapter: Some(c.id.clone()),
                    };
                }
                Err(e) => note(Some(&c.id), Some(e)),
            }
        }
    }
    Selection {
        device: None,
        attempts,
        adapter: None,
    }
}

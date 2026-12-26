//! Bounded synchronous CPU projection. Own one pool per application and call it
//! from a coordinator thread. The caller owns scheduling and the cancellation flag.
use super::{
    Core, Error, ImagePlane, Interactive, ProjectionError, ProjectionScratch, Rays, Settings,
    Slice, TrackedBuffer, Volume, poll,
};

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
};

const BLOCK: usize = 4;
pub const MAX_WORKERS: usize = 16;

#[derive(Debug)]
pub enum PoolError {
    InvalidWorkerCount,
    Spawn(std::io::Error),
    WorkerFailed,
    Projection(ProjectionError),
}
impl From<ProjectionError> for PoolError {
    fn from(e: ProjectionError) -> Self {
        Self::Projection(e)
    }
}
type Result<T> = std::result::Result<T, PoolError>;

struct Task {
    #[cfg(test)]
    cancel_after_first_block: bool,
    #[cfg(test)]
    panic_in_first_block: bool,
    v: Arc<Volume>,
    plane: ImagePlane,
    rays: Rays,
    next: AtomicUsize,
    cancel: Arc<AtomicBool>,
    failed: AtomicBool,
    output: Mutex<Option<Slice>>,
}
impl Task {
    fn execute(&self, buffer: &mut [f64]) -> Result<()> {
        let width = self.plane.columns() as usize;
        let height = self.plane.rows() as usize;
        let stop = || self.cancel.load(Relaxed) || self.failed.load(Relaxed);
        loop {
            poll(&stop)?;
            let y = self.next.fetch_add(BLOCK, Relaxed);
            if y >= height {
                return Ok(());
            }
            let len = (height - y).min(BLOCK) * width;
            #[cfg(test)]
            assert!(!(self.panic_in_first_block && y == 0), "injected fault");
            self.v
                .project_rows(&self.plane, &self.rays, y, &mut buffer[..len], &stop)?;
            let mut guard = self.output.lock().map_err(|_| PoolError::WorkerFailed)?;
            let dst = guard.as_mut().ok_or(PoolError::WorkerFailed)?;
            dst.values.as_mut_slice()[y * width..y * width + len].copy_from_slice(&buffer[..len]);
            #[cfg(test)]
            if self.cancel_after_first_block && y == 0 {
                self.cancel.store(true, Relaxed);
            }
        }
    }
}
struct Job {
    task: Arc<Task>,
    scratch: TrackedBuffer<f64>,
    done: SyncSender<Result<()>>,
}
struct Worker {
    send: Option<SyncSender<Job>>,
    handle: Option<JoinHandle<()>>,
}
impl Worker {
    fn new(i: usize) -> Result<Self> {
        let (send, rx) = mpsc::sync_channel::<Job>(1);
        let handle = thread::Builder::new()
            .name(format!("projection-{i}"))
            .spawn(move || {
                while let Ok(Job {
                    task,
                    mut scratch,
                    done,
                }) = rx.recv()
                {
                    // A fault must not take the worker with it: the pool would
                    // refuse every later request. The task, its lock and the
                    // scratch buffer are all discarded with this request.
                    let r = catch_unwind(AssertUnwindSafe(|| task.execute(scratch.as_mut_slice())))
                        .unwrap_or(Err(PoolError::WorkerFailed));
                    if r.is_err() {
                        task.failed.store(true, Relaxed)
                    }
                    drop(scratch);
                    drop(task);
                    if done.send(r).is_err() {
                        break;
                    }
                }
            })
            .map_err(PoolError::Spawn)?;
        Ok(Self {
            send: Some(send),
            handle: Some(handle),
        })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.send.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// One synchronous request at a time. No hidden queue of old volumes.
pub struct ProjectionPool {
    #[cfg(test)]
    cancel_after_first_block: bool,
    #[cfg(test)]
    panic_in_first_block: bool,
    workers: Vec<Worker>,
    last: usize,
}
impl ProjectionPool {
    pub fn new(limit: usize) -> Result<Self> {
        if !(1..=MAX_WORKERS).contains(&limit) {
            return Err(PoolError::InvalidWorkerCount);
        }
        let workers = (0..limit).map(Worker::new).collect::<Result<Vec<_>>>()?;
        Ok(Self {
            #[cfg(test)]
            cancel_after_first_block: false,
            #[cfg(test)]
            panic_in_first_block: false,
            workers,
            last: 0,
        })
    }
    /// Leave capacity for decode and UI. This is a heuristic, not CPU isolation.
    /// The cap of 12 comes from a Ryzen 7 9800X3D (see docs/MIP_POOL_09C.md):
    /// it met the 512x512, 20 mm target where 8 did not, while 16 bought little
    /// latency for much less concurrent decode throughput.
    pub fn automatic() -> Result<Self> {
        let n = thread::available_parallelism().map_or(1, usize::from);
        Self::new(n.saturating_sub(2).clamp(1, 12))
    }
    pub fn capacity(&self) -> usize {
        self.workers.len()
    }
    /// Zero means caller-only execution or a request rejected before dispatch.
    pub fn last_workers(&self) -> usize {
        self.last
    }
    /// Use a distinct one-way cancellation flag per request. active_limit may
    /// reduce parallelism under decode pressure. One selects the serial path.
    pub fn project(
        &mut self,
        v: &Arc<Volume>,
        plane: ImagePlane,
        s: Settings,
        cancel: &Arc<AtomicBool>,
        active_limit: usize,
    ) -> Result<Slice> {
        self.last = 0;
        if active_limit == 0 {
            return Err(PoolError::InvalidWorkerCount);
        }
        let stop = || cancel.load(Relaxed);
        poll(&stop)?;
        let rays = Rays::new(v, &plane, s)?;
        let width = plane.columns() as usize;
        let height = plane.rows() as usize;
        let pixels = width.checked_mul(height).ok_or(Core(Error::Overflow))?;
        let depth = (2. * rays.half / rays.dt).min(rays.high[rays.axis] / s.step);
        let work = pixels.saturating_mul(1 + depth.ceil() as usize);
        let count = self
            .capacity()
            .min(active_limit)
            .min(height.div_ceil(BLOCK))
            .min(work.div_ceil(65536));
        let serial = || v.project(plane, s, &stop).map_err(PoolError::from);
        if count < 2 {
            return serial();
        }
        let len = width.checked_mul(BLOCK).ok_or(Core(Error::Overflow))?;
        let mut output = v.projection_output(plane)?;
        let mut buffers = Vec::with_capacity(count);
        for _ in 0..count {
            poll(&stop)?;
            match TrackedBuffer::new_filled(&v.manager, ProjectionScratch, Interactive, len, 0.) {
                Ok(buf) => buffers.push(buf),
                Err(_) => break,
            }
        }
        if buffers.len() < 2 {
            drop(buffers);
            v.project_rows(&plane, &rays, 0, output.values.as_mut_slice(), &stop)?;
            poll(&stop)?;
            return Ok(output);
        }
        let task = Arc::new(Task {
            #[cfg(test)]
            cancel_after_first_block: self.cancel_after_first_block,
            #[cfg(test)]
            panic_in_first_block: self.panic_in_first_block,
            v: v.clone(),
            plane,
            rays,
            next: AtomicUsize::new(0),
            cancel: cancel.clone(),
            failed: AtomicBool::new(false),
            output: Mutex::new(Some(output)),
        });
        let (done, results) = mpsc::sync_channel(buffers.len());
        let mut error = None;
        for (worker, scratch) in self.workers.iter().zip(buffers) {
            let job = Job {
                task: task.clone(),
                scratch,
                done: done.clone(),
            };
            if worker.send.as_ref().is_none_or(|tx| tx.send(job).is_err()) {
                task.failed.store(true, Relaxed);
                error = Some(PoolError::WorkerFailed);
                break;
            }
            self.last += 1;
        }
        drop(done);
        // Drain every worker before returning, including on cancellation.
        for _ in 0..self.last {
            match results.recv() {
                Ok(Ok(())) => (),
                Ok(Err(PoolError::Projection(Core(Error::Cancelled)))) => (),
                Ok(Err(e)) => error = Some(e),
                Err(_) => return Err(PoolError::WorkerFailed),
            }
        }
        if let Some(e) = error {
            return Err(e);
        }
        poll(&|| stop() || task.failed.load(Relaxed))?;
        let mut output = task.output.lock().map_err(|_| PoolError::WorkerFailed)?;
        output.take().ok_or(PoolError::WorkerFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Axis, Builder, Mapping, centered};
    use lean_geometry::{PatientPoint, PixelSpacing};
    use lean_resources::{ByteCount, ResourceLimits, ResourceManager};

    #[test]
    fn cancel_after_written_block_then_reuse() {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(2)));
        let planes = [0., 1.].map(|z| {
            centered(
                Axis::Axial,
                PatientPoint::new(0., 0., z),
                PixelSpacing::new(1., 1.),
                256,
                256,
            )
            .unwrap()
        });
        let mut b = Builder::new(&manager, &planes, &|| false).unwrap();
        for k in 0..2 {
            b.push(k, &vec![k as u8; 65536], Mapping::IDENTITY, &|| false)
                .unwrap()
        }
        let v = Arc::new(b.finish().unwrap());
        let base = manager.snapshot().reserved;
        let mut pool = ProjectionPool::new(2).unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        pool.cancel_after_first_block = true;
        assert!(matches!(
            pool.project(&v, planes[0], Settings::default(), &flag, 2),
            Err(PoolError::Projection(Core(Error::Cancelled)))
        ));
        assert!(flag.load(Relaxed));
        assert_eq!(pool.last_workers(), 2);
        assert_eq!(manager.snapshot().reserved, base);
        assert_eq!(Arc::strong_count(&v), 1);
        pool.cancel_after_first_block = false;
        let out = pool
            .project(
                &v,
                planes[0],
                Settings::default(),
                &Arc::new(AtomicBool::new(false)),
                2,
            )
            .unwrap();
        assert!(out.values().iter().all(|&x| x == 1.));
    }

    /// A fault in one request must not disable the pool. The watchdog turns a
    /// deadlock into a test failure.
    #[test]
    fn worker_panic_then_reuse() {
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(4)));
            let planes = [0., 1.].map(|z| {
                let c = PatientPoint::new(0., 0., z);
                centered(Axis::Axial, c, PixelSpacing::new(1., 1.), 256, 256).unwrap()
            });
            let mut b = Builder::new(&manager, &planes, &|| false).unwrap();
            for k in 0..2 {
                b.push(k, &vec![k as u8; 65536], Mapping::IDENTITY, &|| false)
                    .unwrap()
            }
            let v = Arc::new(b.finish().unwrap());
            let base = manager.snapshot().reserved;
            let mut pool = ProjectionPool::new(2).unwrap();
            let run = |pool: &mut ProjectionPool| {
                let flag = Arc::new(AtomicBool::new(false));
                pool.project(&v, planes[0], Settings::default(), &flag, 2)
            };
            pool.panic_in_first_block = true;
            for _ in 0..3 {
                assert!(matches!(run(&mut pool), Err(PoolError::WorkerFailed)));
                assert_eq!(manager.snapshot().reserved, base);
                assert_eq!(Arc::strong_count(&v), 1);
            }
            pool.panic_in_first_block = false;
            let out = run(&mut pool).expect("pool unusable after a worker fault");
            assert_eq!(pool.last_workers(), 2);
            assert!(out.values().iter().all(|&x| x == 1.));
            done.send(()).unwrap();
        });
        finished
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("failed or hung");
    }
}

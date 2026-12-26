//! Axial sliding window (09E.2). The GPU holds a pool of source-slice slots instead of the whole volume.
//!
//! * A slot table maps "k-th slice of this chunk" to a physical slot, so ring order, wrap-around and eviction
//!   never leak into the shader and the shader never assumes slices are adjacent in memory.
//! * Slices already resident are reused (`slot_of`), only missing slices are uploaded. A request is processed
//!   resident-first in chunks of at most `nslots` slices and the chunks combine ON THE GPU (`accumulate`), so
//!   a slab thicker than the pool (or the whole volume) needs one readback only.
//! * Slot bookkeeping is updated only after the upload was handed to the queue. A failed upload leaves the slot
//!   invalid, never "partly valid". Writes are queue-ordered: a write to a slot executes after every earlier
//!   submission that reads it, so an in-flight job (also a retired one) is never overwritten under its feet.
//!   Each chunk is submitted separately for exactly this reason (`write_buffer*` data is applied at the start
//!   of the NEXT submission, so one submission cannot reuse a slot between two of its own dispatches).
use super::{Charge, Flight, Request, Timing, U, bias, check, internal};
use crate::{GpuCache, GpuError as E, wgpu_backend::WgpuTransport};
use lean_volume::{Mapping, Volume};
use std::sync::Arc;
use std::time::Instant;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowStats {
    pub requests: u64,
    pub chunks: u64,
    pub uploaded_slices: u64,
    pub reused_slices: u64,
    pub uploaded_bytes: u64,
    pub evictions: u64,
    /// Pool size in slots and bytes.
    pub slots: usize,
    pub pool_bytes: u64,
}
pub(super) struct Pool {
    pub(super) buf: wgpu::Buffer,
    pipe: wgpu::ComputePipeline,
    slot_codes: u32,
    _charge: Charge,
}
pub(super) struct Window {
    pool: Arc<Pool>,
    nslots: usize,
    /// Slot holding slice `k`, or NONE.
    slot_of: Vec<u32>,
    /// Slice held by slot `s`, or NONE (free or invalid).
    owner: Vec<u32>,
    tick: Vec<u64>,
    clock: u64,
    codes_per_slice: usize,
    pub(super) stats: WindowStats,
}
impl Window {
    /// Slices of `first..=last` that are not resident (they would be uploaded by the next request).
    pub(super) fn missing(&self, first: u32, last: u32) -> u32 {
        (first..=last)
            .filter(|&k| self.slot_of[k as usize] == NONE)
            .count() as u32
    }
    pub(super) fn slice_bytes(&self) -> u64 {
        self.codes_per_slice as u64 * 2
    }
}
/// Pool size from device limits and budget. `forced` lowers it (tests, small devices).
pub(super) fn slots_for(
    slot_bytes: u64,
    nz: usize,
    limit: u64,
    headroom: u64,
    forced: Option<usize>,
) -> usize {
    let by_limit = (limit / slot_bytes) as usize;
    // Half of what is left: the rest stays for readback, parameters, staging and other GPU users.
    let by_budget = (headroom / 2 / slot_bytes) as usize;
    nz.min(by_limit)
        .min(by_budget)
        .min(forced.unwrap_or(usize::MAX))
}
impl Window {
    pub(super) fn new(
        cache: &GpuCache<WgpuTransport>,
        v: &Volume,
        limit: u64,
        forced: Option<usize>,
    ) -> Result<Self, E> {
        let g = v.geometry();
        let per = g.nx() as usize * g.ny() as usize;
        let slot_codes = per.next_multiple_of(2);
        let slot_bytes = slot_codes as u64 * 2;
        let mut headroom = cache.gpu_headroom();
        let mut n = slots_for(slot_bytes, g.nz(), limit, headroom, forced);
        // 12D: idle 2D frames give way before the pool holds fewer slices than it could.
        if n < slots_for(slot_bytes, g.nz(), limit, u64::MAX, forced) {
            cache.trim();
            headroom = cache.gpu_headroom();
            n = slots_for(slot_bytes, g.nz(), limit, headroom, forced);
        }
        if n == 0 {
            return Err(E::GpuBudget {
                requested: slot_bytes,
                limit: headroom,
            });
        }
        let pool_bytes = n as u64 * slot_bytes;
        let charge = cache.charge_slab(pool_bytes, 0)?;
        let t = cache.transport();
        let d = &t.device;
        let shader = t.scoped(|| d.create_shader_module(wgpu::include_wgsl!("window.wgsl")))?;
        let pipe = t.scoped(|| {
            d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &shader,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        })?;
        let buf = t.scoped(|| t.buffer(pool_bytes, U::STORAGE | U::COPY_DST, false))?;
        Ok(Self {
            pool: Arc::new(Pool {
                buf,
                pipe,
                slot_codes: slot_codes as u32,
                _charge: charge,
            }),
            nslots: n,
            slot_of: vec![NONE; g.nz()],
            owner: vec![NONE; n],
            tick: vec![0; n],
            clock: 0,
            codes_per_slice: per,
            stats: WindowStats {
                slots: n,
                pool_bytes,
                ..WindowStats::default()
            },
        })
    }
    fn victim(&self, pinned: &[bool]) -> Option<usize> {
        (0..self.nslots)
            .filter(|&s| !pinned[s])
            .min_by_key(|&s| (self.owner[s] != NONE, self.tick[s]))
    }
    /// Projects slices `q.first..=q.last` into `dst`. Every chunk is one submission; the last one also copies
    /// the result into `read`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        &mut self,
        cache: &GpuCache<WgpuTransport>,
        v: &Volume,
        flight: &mut Flight<'_>,
        q: Request,
        m: Mapping,
        maximum: bool,
        dst: &wgpu::Buffer,
        read: &wgpu::Buffer,
        (w, h): (u32, u32),
        stop: &dyn Fn() -> bool,
        timing: &mut Timing,
    ) -> Result<(), E> {
        let t = cache.transport();
        let d = &t.device;
        let codes = v.biased_codes();
        let size = w as u64 * h as u64 * 4;
        self.stats.requests += 1;
        let (lo, hi) = m.padding.unwrap_or((1, 0));
        let (pad_lo, pad_hi) = ((lo + bias(m)) as u32, (hi + bias(m)) as u32);
        // Resident slices first: they are not evicted by this request's own earlier chunks.
        let (mut order, miss): (Vec<u32>, Vec<u32>) =
            (q.first..=q.last).partition(|&k| self.slot_of[k as usize] != NONE);
        order.extend(miss);
        let chunks: Vec<&[u32]> = order.chunks(self.nslots).collect();
        let last_chunk = chunks.len() - 1;
        for (ci, chunk) in chunks.into_iter().enumerate() {
            check(stop)?;
            let mut pinned = vec![false; self.nslots];
            let mut assigned: Vec<(u32, usize, bool)> = Vec::with_capacity(chunk.len());
            for &k in chunk {
                let s = self.slot_of[k as usize];
                if s != NONE {
                    pinned[s as usize] = true;
                }
            }
            for &k in chunk {
                let s = self.slot_of[k as usize];
                if s != NONE {
                    assigned.push((k, s as usize, false));
                } else {
                    let s = self.victim(&pinned).ok_or(E::Mismatch)?;
                    pinned[s] = true;
                    assigned.push((k, s, true));
                }
            }
            // Uploads: consecutive (slice, slot) pairs go out as one write.
            let began = Instant::now();
            let fresh: Vec<(u32, usize)> = assigned
                .iter()
                .filter(|a| a.2)
                .map(|a| (a.0, a.1))
                .collect();
            let per = self.codes_per_slice;
            let slot_bytes = self.pool.slot_codes as u64 * 2;
            if !fresh.is_empty() {
                let bytes = fresh.len() as u64 * slot_bytes;
                flight.hold(cache.charge_staging(bytes)?);
                let mut i = 0;
                while i < fresh.len() {
                    check(stop)?;
                    let mut j = i + 1;
                    while j < fresh.len()
                        && fresh[j].0 == fresh[j - 1].0 + 1
                        && fresh[j].1 == fresh[j - 1].1 + 1
                    {
                        j += 1;
                    }
                    let run = &fresh[i..j];
                    // The slots of this run are invalid until the write is handed over.
                    for &(_, s) in run {
                        if self.owner[s] != NONE {
                            self.slot_of[self.owner[s] as usize] = NONE;
                            self.owner[s] = NONE;
                            self.stats.evictions += 1;
                        }
                    }
                    let offset = run[0].1 as u64 * slot_bytes;
                    let len = run.len() as u64 * slot_bytes;
                    let mut view = t.scoped(|| {
                        t.queue
                            .write_buffer_with(
                                &self.pool.buf,
                                offset,
                                wgpu::BufferSize::new(len).ok_or(E::Mismatch)?,
                            )
                            .ok_or_else(|| internal("write_buffer_with"))
                    })??;
                    for (r, &(k, _)) in run.iter().enumerate() {
                        let src = &codes[k as usize * per..(k as usize + 1) * per];
                        let base = r * slot_bytes as usize;
                        for (c, part) in src.chunks(8192).enumerate() {
                            let mut buf = [0u8; 16384];
                            let n = part.len() * 2;
                            for (pair, x) in buf[..n].as_chunks_mut::<2>().0.iter_mut().zip(part) {
                                pair.copy_from_slice(&x.to_le_bytes());
                            }
                            let at = base + c * 16384;
                            view.slice(at..at + n).copy_from_slice(&buf[..n]);
                        }
                    }
                    drop(view);
                    for &(k, s) in run {
                        self.owner[s] = k;
                        self.slot_of[k as usize] = s as u32;
                    }
                    i = j;
                }
                self.stats.uploaded_slices += fresh.len() as u64;
                self.stats.uploaded_bytes += fresh.len() as u64 * per as u64 * 2;
                timing.uploaded_slices += fresh.len() as u32;
                timing.uploaded_bytes += fresh.len() as u64 * per as u64 * 2;
            }
            let reused = (assigned.len() - fresh.len()) as u64;
            self.stats.reused_slices += reused;
            timing.reused_slices += reused as u32;
            for &(_, s, _) in &assigned {
                self.clock += 1;
                self.tick[s] = self.clock;
            }
            timing.upload += began.elapsed();
            // Chunk dispatch.
            let began = Instant::now();
            let table = t.scoped(|| t.buffer(assigned.len() as u64 * 4, U::STORAGE, true))?;
            {
                let mut view = table.get_mapped_range_mut(..).map_err(internal)?;
                for (i, a) in assigned.iter().enumerate() {
                    view.slice(i * 4..i * 4 + 4)
                        .copy_from_slice(&(a.1 as u32).to_le_bytes());
                }
            }
            table.unmap();
            let params = t.scoped(|| t.buffer(32, U::UNIFORM, true))?;
            {
                let mut view = params.get_mapped_range_mut(..).map_err(internal)?;
                let p = [
                    w,
                    h,
                    self.pool.slot_codes,
                    assigned.len() as u32,
                    u32::from(maximum),
                    pad_lo,
                    pad_hi,
                    u32::from(ci > 0),
                ];
                for (i, x) in p.iter().enumerate() {
                    view.slice(i * 4..i * 4 + 4)
                        .copy_from_slice(&x.to_le_bytes());
                }
            }
            params.unmap();
            let pool = self.pool.clone();
            let (group, cmd) = t.scoped(|| {
                let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pool.pipe.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: pool.buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: table.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: dst.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: params.as_entire_binding(),
                        },
                    ],
                });
                let mut enc = d.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&pool.pipe);
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
                }
                if ci == last_chunk {
                    enc.copy_buffer_to_buffer(dst, 0, read, 0, size);
                }
                (group, enc.finish())
            })?;
            timing.encode += began.elapsed();
            check(stop)?;
            cache.open_projection()?;
            flight.hold((table, params, group, pool));
            let began = Instant::now();
            flight.submit(cmd)?;
            timing.submit += began.elapsed();
            self.stats.chunks += 1;
            timing.chunks += 1;
        }
        Ok(())
    }
}

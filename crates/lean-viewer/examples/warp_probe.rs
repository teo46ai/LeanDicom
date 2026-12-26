//! Isolates the transfer cost on WARP without a surface: `cargo run -p lean-viewer --release
//! --example warp_probe`. Times are measured by WAITING from submission to completion (for the
//! measurement only; the application never waits).

use std::time::Instant;

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

fn main() {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(desc);
    for adapter in block_on(instance.enumerate_adapters(wgpu::Backends::DX12)) {
        let info = adapter.get_info();
        // Candidate for avoiding the staging belt: a primary buffer that can be mapped on the CPU
        // (a native wgpu feature).
        let mappable = adapter
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: if mappable {
                wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
            } else {
                wgpu::Features::empty()
            },
            ..Default::default()
        }))
        .expect("device");
        println!("adapter: {} ({:?})", info.name, info.device_type);
        for side in [512u32, 2048] {
            let size = u64::from(side) * u64::from(side);
            let data = vec![7u8; size as usize];
            let buffer = |usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            let dst = buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE);
            let src = buffer(wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let time = |name: &str, work: &dyn Fn()| {
                let mut ms: Vec<f64> = (0..12)
                    .map(|_| {
                        let start = Instant::now();
                        work();
                        queue.submit([]);
                        device
                            .poll(wgpu::PollType::wait_indefinitely())
                            .expect("bekleme");
                        start.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                ms.sort_by(f64::total_cmp);
                println!("  {side}² {name:<28} p50 {:8.2} ms", ms[ms.len() / 2]);
            };
            time("empty submission", &|| {});
            if mappable {
                let primary = buffer(wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC);
                time("mappable buffer", &|| {
                    primary.map_async(wgpu::MapMode::Write, .., |_| {});
                    device
                        .poll(wgpu::PollType::wait_indefinitely())
                        .expect("bekleme");
                    primary
                        .get_mapped_range_mut(..)
                        .expect("mapping")
                        .copy_from_slice(&data);
                    primary.unmap();
                    let mut e = device.create_command_encoder(&Default::default());
                    e.copy_buffer_to_buffer(&primary, 0, &dst, 0, size);
                    queue.submit([e.finish()]);
                });
            }
            time("write_buffer", &|| queue.write_buffer(&dst, 0, &data));
            time("write_texture R8Uint", &|| {
                queue.write_texture(
                    texture.as_image_copy(),
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(side),
                        rows_per_image: None,
                    },
                    texture.size(),
                )
            });
            time("copy_buffer_to_buffer", &|| {
                let mut e = device.create_command_encoder(&Default::default());
                e.copy_buffer_to_buffer(&src, 0, &dst, 0, size);
                queue.submit([e.finish()]);
            });
        }
    }
}

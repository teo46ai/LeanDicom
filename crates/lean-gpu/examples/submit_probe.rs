//! 09E.2 stall audit: raw wgpu, no lean-gpu code. After an idle gap, time `Queue::submit` of (a) nothing,
//! (b) one tiny copy command. `submit_probe <dx12|vulkan> <gap_ms> <n>`. Prints percentiles and counts >10 ms.
use std::time::{Duration, Instant};
fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    let mut cx = Context::from_waker(Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}
fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let be = if a[0] == "vulkan" {
        wgpu::Backends::VULKAN
    } else {
        wgpu::Backends::DX12
    };
    let gap: u64 = a[1].parse().unwrap();
    let n: usize = a[2].parse().unwrap();
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let ad = block(inst.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }));
    let _ = be;
    let ad = block(inst.enumerate_adapters(be))
        .into_iter()
        .find(|x| x.get_info().device_type == wgpu::DeviceType::DiscreteGpu)
        .or(ad.ok())
        .expect("adapter");
    println!("# {:?} {}", ad.get_info().backend, ad.get_info().name);
    let (dev, q) = block(ad.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let buf = |u| {
        dev.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: u,
            mapped_at_creation: false,
        })
    };
    let (src, dst) = (
        buf(wgpu::BufferUsages::COPY_SRC),
        buf(wgpu::BufferUsages::COPY_DST),
    );
    for kind in ["cpu", "empty", "empty-spin", "copy"] {
        let mut t = Vec::new();
        for _ in 0..n {
            if kind.ends_with("spin") {
                let end = Instant::now() + Duration::from_millis(gap);
                while Instant::now() < end {
                    std::hint::spin_loop();
                }
            } else {
                std::thread::sleep(Duration::from_millis(gap));
            }
            let cmds: Vec<wgpu::CommandBuffer> = if kind == "copy" {
                let mut e = dev.create_command_encoder(&Default::default());
                e.copy_buffer_to_buffer(&src, 0, &dst, 0, 256);
                vec![e.finish()]
            } else {
                vec![]
            };
            let t0 = Instant::now();
            if kind == "cpu" {
                let mut x = 0u64;
                for i in 0..20_000u64 {
                    x = x.wrapping_add(std::hint::black_box(i));
                }
                std::hint::black_box(x);
            } else {
                q.submit(cmds);
            }
            t.push(t0.elapsed().as_secs_f64() * 1e3);
            let _ = dev.poll(wgpu::PollType::wait_indefinitely());
        }
        let over = |x: f64| t.iter().filter(|&&y| y > x).count();
        let mut s = t.clone();
        println!(
            "{kind}\tgap={gap}\tn={n}\tp50={:.3}\tp95={:.3}\tp99={:.3}\tmax={:.2}\t>1={}\t>10={}\t>50={}\t>100={}",
            pct(&mut s, 0.5),
            pct(&mut s, 0.95),
            pct(&mut s, 0.99),
            pct(&mut s, 1.0),
            over(1.),
            over(10.),
            over(50.),
            over(100.)
        );
    }
}

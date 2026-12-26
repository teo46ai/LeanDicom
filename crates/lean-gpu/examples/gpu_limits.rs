//! 09E.2 limits probe: adapter-reported vs requested vs effective storage limits, default and opt-in.
//! `gpu_limits [request_mib]` (default request 1024 MiB). Prints only limits and adapter names.
use lean_gpu::{Backend, ConnectOptions, connect, limit_report, request_storage_limit};
fn main() {
    let ask: u64 = std::env::args().nth(1).map_or(1024, |x| x.parse().unwrap());
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    for a in pollster_free(inst.enumerate_adapters(wgpu::Backends::DX12 | wgpu::Backends::VULKAN)) {
        let i = a.get_info();
        let l = a.limits();
        println!(
            "ADAPTER\t{:?}\t{}\t{:?}\tmax_binding={} MiB\tmax_buffer={} MiB\tmax_storage_bufs_per_stage={}\tmax_bind_groups={}\tmax_wg_per_dim={}",
            i.backend,
            i.name,
            i.device_type,
            l.max_storage_buffer_binding_size >> 20,
            l.max_buffer_size >> 20,
            l.max_storage_buffers_per_shader_stage,
            l.max_bind_groups,
            l.max_compute_workgroups_per_dimension
        );
        let r = limit_report(&a);
        println!(
            "  default request: binding={} MiB buffer={} MiB",
            r.requested_binding >> 20,
            r.requested_buffer >> 20
        );
    }
    for (name, backend) in [("DX12", Backend::Dx12), ("Vulkan", Backend::Vulkan)] {
        for (label, req) in [("default", 0u64), ("opt-in", ask << 20)] {
            request_storage_limit(req);
            match connect(backend, &ConnectOptions::default()) {
                Ok(t) => {
                    let (bind, buf) = t.effective_storage_limits();
                    println!(
                        "EFFECTIVE\t{name}\t{label}\trequest={} MiB\tbinding={} MiB\tbuffer={} MiB",
                        req >> 20,
                        bind >> 20,
                        buf >> 20
                    );
                }
                Err(e) => println!("EFFECTIVE\t{name}\t{label}\tERR {e:?}"),
            }
        }
    }
}
fn pollster_free<T>(f: impl std::future::Future<Output = T>) -> T {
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

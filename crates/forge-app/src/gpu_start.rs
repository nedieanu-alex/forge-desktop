use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

#[cfg(any(windows, target_os = "macos"))]
use eframe::egui_wgpu::{PrebuiltRenderer, Renderer, RendererOptions, WgpuSetupExisting};
use eframe::egui_wgpu::{
    WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew, WgpuSetupPending, WgpuSetupSender,
};
#[cfg(any(windows, target_os = "macos"))]
use eframe::wgpu;

#[cfg(any(windows, target_os = "macos"))]
const EXPECTED_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;

pub fn start(config: &mut WgpuConfiguration) -> bool {
    start_with(config, create)
}

pub fn start_with(
    config: &mut WgpuConfiguration,
    work: impl FnOnce(WgpuSetupCreateNew, WgpuSetupSender) + Send + 'static,
) -> bool {
    let WgpuSetup::CreateNew(setup) = &config.wgpu_setup else {
        return false;
    };
    if setup.native_adapter_selector.is_some() {
        return false;
    }
    let (pending, sender) = WgpuSetupPending::new(setup.clone());
    let setup = setup.clone();
    let spawned = std::thread::Builder::new()
        .name("forge-gpu".to_owned())
        .spawn(move || work(setup, sender));
    if spawned.is_err() {
        return false;
    }
    config.wgpu_setup = WgpuSetup::Pending(pending);
    true
}

#[cfg(any(windows, target_os = "macos"))]
fn create(setup: WgpuSetupCreateNew, sender: WgpuSetupSender) {
    let instance = block_on(WgpuSetup::CreateNew(setup.clone()).new_instance());
    sender.instance(instance.clone());
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: setup.power_preference,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    })) else {
        tracing::warn!("early graphics start: no adapter; the window will look again");
        return;
    };
    let Ok((device, queue)) =
        block_on(adapter.request_device(&(setup.device_descriptor)(&adapter)))
    else {
        tracing::warn!("early graphics start: no device; the window will look again");
        return;
    };
    let options = RendererOptions::default();
    let renderer = Renderer::new(&device, EXPECTED_FORMAT, options);
    sender.ready(
        WgpuSetupExisting {
            instance,
            adapter,
            device,
            queue,
        },
        Some(PrebuiltRenderer {
            format: EXPECTED_FORMAT,
            options,
            renderer,
        }),
    );
}

#[cfg(not(any(windows, target_os = "macos")))]
fn create(_setup: WgpuSetupCreateNew, _sender: WgpuSetupSender) {}

#[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}

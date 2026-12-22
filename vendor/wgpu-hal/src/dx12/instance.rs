use alloc::{string::String, sync::Arc, vec::Vec};

use parking_lot::RwLock;
use windows::Win32::{Foundation, Graphics::Dxgi};

use super::SurfaceTarget;
use crate::{
    auxil,
    dx12::{
        device_creation::DeviceFactory, shader_compilation::CompilerContainer, D3D12Lib, DCompLib,
    },
};

impl crate::Instance for super::Instance {
    type A = super::Api;

    unsafe fn init(desc: &crate::InstanceDescriptor<'_>) -> Result<Self, crate::InstanceError> {
        profiling::scope!("Init DX12 Backend");
        let lib_main = D3D12Lib::new().map_err(|e| {
            crate::InstanceError::with_source(String::from("failed to load d3d12.dll"), e)
        })?;

        // Create DeviceFactory first so we know which debug path to use
        let device_factory =
            DeviceFactory::new(&lib_main, desc.backend_options.dx12.agility_sdk.as_ref())?;

        device_factory.enable_debug_layer(&lib_main, desc.flags);

        let (lib_dxgi, factory) = auxil::dxgi::factory::create_factory(desc.flags)?;

        // Create IDXGIFactoryMedia
        let factory_media = lib_dxgi.create_factory_media().ok();

        let mut supports_allow_tearing = false;
        if let Some(factory5) = factory.as_factory5() {
            let mut allow_tearing = Foundation::FALSE;
            let hr = unsafe {
                factory5.CheckFeatureSupport(
                    Dxgi::DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    <*mut _>::cast(&mut allow_tearing),
                    size_of_val(&allow_tearing) as u32,
                )
            };

            match hr {
                Err(err) => log::warn!("Unable to check for tearing support: {err}"),
                Ok(()) => supports_allow_tearing = true,
            }
        }

        // Initialize the shader compiler
        let compiler_container = match desc.backend_options.dx12.shader_compiler.clone() {
            wgt::Dx12Compiler::DynamicDxc { dxc_path } => {
                CompilerContainer::new_dynamic_dxc(dxc_path.into()).map_err(|e| {
                    crate::InstanceError::with_source(String::from("Failed to load dynamic DXC"), e)
                })?
            }
            wgt::Dx12Compiler::StaticDxc => CompilerContainer::new_static_dxc().map_err(|e| {
                crate::InstanceError::with_source(String::from("Failed to load static DXC"), e)
            })?,
            wgt::Dx12Compiler::Fxc => CompilerContainer::new_fxc().map_err(|e| {
                crate::InstanceError::with_source(String::from("Failed to load FXC"), e)
            })?,
            wgt::Dx12Compiler::Auto => {
                if cfg!(static_dxc) {
                    // Prefer static DXC if its compiled in
                    CompilerContainer::new_static_dxc().map_err(|e| {
                        crate::InstanceError::with_source(
                            String::from("Failed to load static DXC"),
                            e,
                        )
                    })?
                } else {
                    // Try to load dynamic DXC
                    let dynamic = CompilerContainer::new_dynamic_dxc("dxcompiler.dll".into());
                    match dynamic {
                        Ok(v) => v,
                        Err(super::shader_compilation::GetContainerError::FailedToLoad(..)) => {
                            // If it can't be found load FXC
                            CompilerContainer::new_fxc().map_err(|e| {
                                crate::InstanceError::with_source(
                                    String::from("Failed to load FXC"),
                                    e,
                                )
                            })?
                        }
                        Err(e) => {
                            // If another error occurs when loading static DXC return that error
                            return Err(crate::InstanceError::with_source(
                                String::from("Failed to load dynamic DXC"),
                                e,
                            ));
                        }
                    }
                }
            }
        };

        match compiler_container {
            CompilerContainer::DynamicDxc(..) => {
                log::debug!("Using dynamic DXC for shader compilation")
            }
            CompilerContainer::StaticDxc(..) => {
                log::debug!("Using static DXC for shader compilation")
            }
            CompilerContainer::Fxc(..) => {
                log::debug!("Using FXC for shader compilation")
            }
        }

        Ok(Self {
            // The call to create_factory will only succeed if we get a factory4, so this is safe.
            factory,
            factory_media,
            library: Arc::new(lib_main),
            device_factory: Arc::new(device_factory),
            dcomp_lib: Arc::new(DCompLib::new()),
            presentation_system: desc.backend_options.dx12.presentation_system,
            _lib_dxgi: lib_dxgi,
            supports_allow_tearing,
            flags: desc.flags,
            memory_budget_thresholds: desc.memory_budget_thresholds,
            compiler_container: Arc::new(compiler_container),
            options: desc.backend_options.dx12.clone(),
            telemetry: desc.telemetry,
        })
    }

    unsafe fn create_surface(
        &self,
        display_handle: raw_window_handle::RawDisplayHandle,
        window_handle: raw_window_handle::RawWindowHandle,
    ) -> Result<super::Surface, crate::InstanceError> {
        assert!(matches!(
            display_handle,
            raw_window_handle::RawDisplayHandle::Windows(_)
        ));
        match window_handle {
            raw_window_handle::RawWindowHandle::Win32(handle) => {
                // https://github.com/rust-windowing/raw-window-handle/issues/171
                let handle = Foundation::HWND(handle.hwnd.get() as *mut _);
                let target = match self.presentation_system {
                    wgt::Dx12SwapchainKind::DxgiFromHwnd => SurfaceTarget::WndHandle(handle),
                    wgt::Dx12SwapchainKind::DxgiFromVisual => SurfaceTarget::VisualFromWndHandle {
                        handle,
                        dcomp_state: Default::default(),
                    },
                };

                Ok(super::Surface {
                    factory: self.factory.clone(),
                    factory_media: self.factory_media.clone(),
                    target,
                    supports_allow_tearing: self.supports_allow_tearing,
                    swap_chain: RwLock::new(None),
                    options: self.options.clone(),
                    hdr_source: Some(auxil::dxgi::hdr::DxgiHdrSource::new(handle)),
                })
            }
            _ => Err(crate::InstanceError::new(format!(
                "window handle {window_handle:?} is not a Win32 handle"
            ))),
        }
    }

    unsafe fn enumerate_adapters(
        &self,
        _surface_hint: Option<&super::Surface>,
    ) -> Vec<crate::ExposedAdapter<super::Api>> {
        let adapters = auxil::dxgi::factory::enumerate_adapters(self.factory.clone());
        let Some(order_of) = EXPOSE_ORDER.get() else {
            return adapters
                .into_iter()
                .filter_map(|raw| self.expose_adapter(raw))
                .collect();
        };

        let preference = self.preference_order();
        let summaries: Vec<AdapterSummary> = adapters
            .iter()
            .map(|adapter| summarize(adapter, &preference))
            .collect();
        let mut candidates: Vec<Option<_>> = adapters.into_iter().map(Some).collect();
        let mut exposed = Vec::new();
        for index in order_of(&summaries) {
            let Some(raw) = candidates.get_mut(index).and_then(Option::take) else {
                continue;
            };
            if let Some(found) = self.expose_adapter(raw) {
                exposed.push(found);
                break;
            }
        }
        exposed
    }
}

impl super::Instance {
    fn expose_adapter(
        &self,
        raw: auxil::dxgi::factory::DxgiAdapter,
    ) -> Option<crate::ExposedAdapter<super::Api>> {
        super::Adapter::expose(
            raw,
            &self.library,
            &self.device_factory,
            &self.dcomp_lib,
            self.flags,
            self.memory_budget_thresholds,
            self.compiler_container.clone(),
            self.options.clone(),
            self.telemetry,
        )
    }

    /// Adapter identities in the order DXGI lists them for a high-performance request.
    fn preference_order(&self) -> Vec<(i32, u32)> {
        let auxil::dxgi::factory::DxgiFactory::Factory6(factory) = &self.factory else {
            return Vec::new();
        };
        let mut order = Vec::new();
        for index in 0.. {
            let Ok(found) = (unsafe {
                factory.EnumAdapterByGpuPreference::<Dxgi::IDXGIAdapter1>(
                    index,
                    Dxgi::DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                )
            }) else {
                break;
            };
            if let Ok(desc) = unsafe { found.GetDesc1() } {
                order.push((desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart));
            }
        }
        order
    }
}

fn summarize(
    adapter: &auxil::dxgi::factory::DxgiAdapter,
    preference: &[(i32, u32)],
) -> AdapterSummary {
    let Ok(desc) = (unsafe { adapter.GetDesc2() }) else {
        return AdapterSummary {
            name: String::new(),
            vendor_id: 0,
            device_id: 0,
            software: false,
            preference_rank: usize::MAX,
            dedicated_video_memory: 0,
        };
    };
    let identity = (desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart);
    AdapterSummary {
        name: auxil::dxgi::conv::map_adapter_name(desc.Description),
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        software: Dxgi::DXGI_ADAPTER_FLAG(desc.Flags as i32)
            .contains(Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE),
        preference_rank: preference
            .iter()
            .position(|candidate| *candidate == identity)
            .unwrap_or(usize::MAX),
        dedicated_video_memory: desc.DedicatedVideoMemory as u64,
    }
}

/// What a DXGI adapter is, as far as choosing which one to expose goes.
#[derive(Clone, Debug)]
pub struct AdapterSummary {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub software: bool,
    /// Position in DXGI's high-performance listing; `usize::MAX` when it is not listed.
    pub preference_rank: usize,
    pub dedicated_video_memory: u64,
}

type ExposeOrder = fn(&[AdapterSummary]) -> Vec<usize>;

static EXPOSE_ORDER: std::sync::OnceLock<ExposeOrder> = std::sync::OnceLock::new();

/// Forge patch. Without this, every adapter is exposed, and exposing one
/// creates a D3D12 device and loads its driver. With it, `order_of` returns indices into the
/// adapter list in the order to try; the first adapter that exposes successfully is the only one
/// exposed, so a failing adapter falls through to the next. The first call wins.
pub fn set_expose_order(order_of: ExposeOrder) {
    let _ = EXPOSE_ORDER.set(order_of);
}

/// Whether `set_expose_order` has been called in this process.
pub fn expose_order_is_set() -> bool {
    EXPOSE_ORDER.get().is_some()
}

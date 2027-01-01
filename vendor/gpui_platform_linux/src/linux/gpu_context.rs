//! RULOGMAN PATCH: opens the GPU through one graphics API rather than two.
//!
//! Upstream asks for Vulkan and OpenGL together, tries the adapters of both in
//! order of preference and keeps the instance they came from — so the drivers
//! of the API that was not picked stay loaded for as long as the process runs.
//!
//! Here each API is opened by itself, in the order upstream would have arrived
//! at, and the one that fails is closed before the next is tried. The adapter
//! picked is the one upstream picks. What it saves is greatest, 20 to 50 MB,
//! where the first attempt succeeds: some of Vulkan's libraries refuse to be
//! unloaded, so a machine that ends up on OpenGL is still left with those.

use gpui_renderer_wgpu::{CompositorGpuHint, GpuContext, WgpuContext, WgpuSurfaceConfig, wgpu};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

/// The APIs to try, and whether each may answer with a software renderer.
///
/// Upstream ranks a discrete or an integrated GPU above everything else, Vulkan
/// above OpenGL on the same kind of GPU, and software renderers last.
const ATTEMPTS: [(wgpu::Backends, bool); 3] = [
    (wgpu::Backends::VULKAN, false),
    (wgpu::Backends::GL, false),
    (wgpu::Backends::VULKAN, true),
];

/// Fills `gpu_context` for `window`, unless another window already has.
///
/// Leaves it empty when no attempt succeeds, and when `GPUI_DEVICE_ID` names
/// the GPU to use: `WgpuRenderer::new` then goes through upstream's own
/// selection, which looks at every adapter there is.
pub(crate) fn open_gpu_context<W>(
    gpu_context: &GpuContext,
    window: &W,
    config: &WgpuSurfaceConfig,
    compositor_gpu: Option<CompositorGpuHint>,
) where
    W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
{
    if gpu_context.borrow().is_some() || std::env::var_os("GPUI_DEVICE_ID").is_some() {
        return;
    }
    for (backends, software) in ATTEMPTS {
        match open(backends, software, window, config, compositor_gpu) {
            Ok(context) => {
                *gpu_context.borrow_mut() = Some(context);
                return;
            }
            Err(error) => log::info!("{backends:?} (software: {software}): {error:#}"),
        }
    }
}

/// Opens one API, and answers with a context only if it can draw to `window`.
fn open<W>(
    backends: wgpu::Backends,
    software: bool,
    window: &W,
    config: &WgpuSurfaceConfig,
    compositor_gpu: Option<CompositorGpuHint>,
) -> anyhow::Result<WgpuContext>
where
    W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
{
    // Everything but the backends is what `WgpuContext::instance` asks for.
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::default(),
        backend_options: wgpu::BackendOptions::default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: Some(Box::new(window.clone())),
    });
    let window_handle = window.window_handle()?;
    // SAFETY: the window outlives this surface, which is dropped on return. The
    // renderer makes its own from the instance kept in the context.
    let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: None,
            raw_window_handle: window_handle.as_raw(),
        })?
    };
    if software {
        return WgpuContext::new(instance, &surface, config, compositor_gpu);
    }
    let context = WgpuContext::new_rejecting_software(instance, &surface, config, compositor_gpu)?;
    // Upstream ranks a virtual GPU below OpenGL, unless it is the one the
    // compositor draws with. It still gets its turn after OpenGL has had one,
    // on the last attempt.
    let info = context.adapter.get_info();
    let compositors = compositor_gpu.is_some_and(|hint| {
        info.device != 0 && (info.vendor, info.device) == (hint.vendor_id, hint.device_id)
    });
    anyhow::ensure!(
        info.device_type != wgpu::DeviceType::VirtualGpu || compositors,
        "a virtual GPU, and not the compositor's"
    );
    Ok(context)
}

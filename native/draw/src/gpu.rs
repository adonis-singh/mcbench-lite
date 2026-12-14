// The wgpu side: the adapter and device, see_build's pipelines (sky, quads,
// entities, the downscale, and a surface pass for coverage masks), the two
// atlases, scenes uploaded in bounded buffers, and offscreen pictures read
// back. Nothing here opens a window; a window's swapchain can take the same
// pipelines (`Renderer::new` takes the colour format).

use crate::assets::Atlas;
use crate::camera::{fog_range, to_f32, Camera, Frame, MAX_CAMERA_DISTANCE};
use crate::scene::{Instance, INSTANCE_BYTES, UNIT_QUAD_BYTES};
use std::sync::{Arc, Mutex};

pub const SAMPLES: u32 = 4;
pub const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SURFACE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
// Bytes of quads per buffer: the downlevel limit of a storage buffer binding (128 MiB).
pub const BATCH_BYTES: u64 = 128 << 20;
// Quads per u32 index buffer chunk (262,144 * 6 * 4 B = 6 MiB).
pub const INDEX_CHUNK_QUADS: u32 = 262_144;
pub const FOG_COLOR: [f32; 4] = [0.74, 0.84, 0.94, 1.0];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Uniforms {
    pub(crate) vp: [f32; 16],
    pub(crate) sky_unproject: [f32; 16],
    pub(crate) eye: [f32; 4],
    pub(crate) view_z_row: [f32; 4],
    pub(crate) fog_color: [f32; 4],
    pub(crate) params: [f32; 4],
    pub(crate) fog: [f32; 4],
}

// Which adapter hello asks for (PROTOCOL.md): a hardware one, or the
// software floor (`software`, hello's `adapter: "software"`, for tests and
// CI), and on Linux the floor's driver library (hello's
// `assets.softwareVulkan`).
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub software: bool,
    pub software_vulkan: Option<std::path::PathBuf>,
}

// The backends hardware adapters are looked for on, in order, on this
// platform.
pub fn platform_order() -> Vec<(&'static str, wgpu::Backends)> {
    if cfg!(target_os = "macos") {
        vec![("metal", wgpu::Backends::METAL)]
    } else if cfg!(target_os = "windows") {
        vec![
            ("dx12", wgpu::Backends::DX12),
            ("vulkan", wgpu::Backends::VULKAN),
        ]
    } else {
        vec![
            ("vulkan", wgpu::Backends::VULKAN),
            ("gl", wgpu::Backends::GL),
        ]
    }
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub software: bool,
}

// What went wrong with the device: wgpu's lost callback and its errors.
#[derive(Default)]
pub struct Health {
    pub lost: Option<String>,
    pub error: Option<String>,
}

pub struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
    pub health: Arc<Mutex<Health>>,
    // The device owner installs the callbacks only once. Never replace
    // GPUI's lost-device or validation callbacks on a shared device.
    window: Option<mcbench_render::live::WindowGpu>,
    // Buffers of quads written in place (mappable): on an adapter whose
    // memory is the CPU's (Apple's GPUs, SwiftShader), so no staging copy of
    // a world's quads is made beside them (on the M3 the staging was let go
    // late: a 3 million block world held 2.2 GB to upload 1 GB of quads).
    pub direct: bool,
}

impl Gpu {
    // The adapter (native/draw-floor/README.md): the first hardware one
    // (any device type but Cpu; a discrete GPU before an integrated one) of
    // the platform's backends in turn. With none, or when the floor is
    // asked for: on Linux the shipped SwiftShader opened directly (system
    // software drivers are passed over, so every machine without a GPU
    // draws with the same tested driver); on Windows wgpu's WARP; on macOS
    // an error. Then a device with the downlevel limits of its kind at the
    // adapter's texture sizes.
    pub fn open(choice: &Choice) -> Result<Gpu, String> {
        let mut reasons = Vec::new();
        if !choice.software {
            for (name, backends) in platform_order() {
                let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                    backends,
                    ..wgpu::InstanceDescriptor::new_without_display_handle()
                });
                let mut adapters: Vec<wgpu::Adapter> =
                    pollster::block_on(instance.enumerate_adapters(backends))
                        .into_iter()
                        .filter(|a| a.get_info().device_type != wgpu::DeviceType::Cpu)
                        .collect();
                adapters.sort_by_key(|a| a.get_info().device_type != wgpu::DeviceType::DiscreteGpu);
                match adapters.into_iter().next() {
                    Some(adapter) => match Gpu::with(adapter) {
                        Ok(gpu) => return Ok(gpu),
                        Err(e) => reasons.push(format!("{name}: {e}")),
                    },
                    None => reasons.push(format!("{name}: no hardware adapter")),
                }
            }
        }
        Gpu::floor(choice).map_err(|e| {
            if reasons.is_empty() {
                e
            } else {
                format!("{e} (hardware: {})", reasons.join("; "))
            }
        })
    }

    #[cfg(target_os = "linux")]
    fn floor(choice: &Choice) -> Result<Gpu, String> {
        // Linux builds without a shipped floor (arm64 in this stage) get no
        // softwareVulkan: nothing else is searched for.
        let driver = choice.software_vulkan.as_ref().ok_or_else(|| format!("This machine has no graphics adapter, and this build for Linux {} ships no software renderer", std::env::consts::ARCH))?;
        let instance = crate::floor::direct_vulkan(driver)?;
        let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
            .into_iter()
            .next()
            .ok_or_else(|| {
                format!(
                    "No graphics adapter: {} offers no Vulkan device",
                    driver.display()
                )
            })?;
        Gpu::with(adapter)
    }

    #[cfg(target_os = "windows")]
    fn floor(_choice: &Choice) -> Result<Gpu, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: true,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("No graphics adapter: Direct3D 12 offers no WARP adapter: {e}"))?;
        Gpu::with(adapter)
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    fn floor(choice: &Choice) -> Result<Gpu, String> {
        Err(if choice.software {
            "No software adapter on macOS: Metal or nothing".to_string()
        } else {
            "No Metal device".to_string()
        })
    }

    fn with(adapter: wgpu::Adapter) -> Result<Gpu, String> {
        let info = adapter.get_info();
        // The quads are read from storage buffers in the vertex shader and drawn
        // as 4-vertex indexed quads with base_vertex offsets.
        let flags = adapter.get_downlevel_capabilities().flags;
        if !flags.contains(wgpu::DownlevelFlags::VERTEX_STORAGE) {
            return Err(format!(
                "{} ({:?}) cannot read storage buffers in a vertex shader",
                info.name, info.backend
            ));
        }
        if !flags.contains(wgpu::DownlevelFlags::BASE_VERTEX) {
            return Err(format!(
                "{} ({:?}) does not support base-vertex indexed draws",
                info.name, info.backend
            ));
        }
        let base = wgpu::Limits::downlevel_defaults();
        let adapter_limits = adapter.limits();
        let mut required_limits = base.using_resolution(adapter_limits.clone());
        required_limits.max_storage_buffers_per_shader_stage =
            8.min(adapter_limits.max_storage_buffers_per_shader_stage);
        let direct = matches!(
            info.device_type,
            wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Cpu
        ) && info.backend != wgpu::Backend::Dx12
            && adapter
                .features()
                .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("mcbench-draw"),
            required_features: if direct {
                wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
            } else {
                wgpu::Features::empty()
            },
            required_limits,
            // The allocator's blocks of 8 to 64 MB on the GPU and 4 to 32 MB
            // in host memory (wgpu-hal 30.0.2, AllocationSizes), not the
            // default's 128 to 256 and 64 to 128: on NVIDIA's Vulkan driver
            // the first readback buffer (the pick's 256 bytes) took a host
            // block of 128 MB, all of it resident in the process.
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| format!("No device on {}: {e}", info.name))?;
        let health = Arc::new(Mutex::new(Health::default()));
        let h = health.clone();
        device.on_uncaptured_error(Arc::new(move |e| {
            let mut h = h.lock().unwrap();
            if h.error.is_none() {
                h.error = Some(e.to_string());
            }
        }));
        let h = health.clone();
        device.set_device_lost_callback(move |reason, message| {
            h.lock().unwrap().lost = Some(format!("{reason:?}: {message}"));
        });
        Ok(Gpu {
            adapter,
            device,
            queue,
            info,
            health,
            window: None,
            direct,
        })
    }

    pub(crate) fn from_window(window: mcbench_render::live::WindowGpu) -> Self {
        Self {
            adapter: window.adapter.clone(),
            info: window.adapter.get_info(),
            device: window.device.clone(),
            queue: window.queue.clone(),
            health: Default::default(),
            direct: false,
            window: Some(window),
        }
    }

    pub(crate) fn shared(&self) -> bool {
        self.window.is_some()
    }

    pub(crate) fn health(&self) -> std::sync::MutexGuard<'_, Health> {
        let mut h = self.health.lock().unwrap();
        if let Some(window) = &self.window {
            let (lost, error) = (window.status)();
            if lost {
                h.lost = Some("window GPU device lost".into());
            }
            if h.error.is_none() {
                h.error = error;
            }
        }
        h
    }

    pub fn report(&self) -> AdapterReport {
        let i = &self.info;
        AdapterReport {
            name: i.name.clone(),
            backend: format!("{:?}", i.backend),
            device_type: format!("{:?}", i.device_type),
            driver: i.driver.clone(),
            driver_info: i.driver_info.clone(),
            software: i.device_type == wgpu::DeviceType::Cpu,
        }
    }

    // Waits for the GPU; a lost device or an error wgpu reported is an
    // error naming it.
    // On Metal, the device's allocated size (MTLDevice.currentAllocatedSize):
    // the GPU memory its live resources hold, which the physical footprint
    // still counts for up to a second and more after they are let go.
    // None on the other backends.
    pub fn allocated(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            use objc2_metal::MTLDevice;
            // SAFETY: the hal device is only read, on this thread.
            let device = unsafe { self.device.as_hal::<wgpu::hal::api::Metal>() }?;
            Some(device.raw_device().currentAllocatedSize() as u64)
        }
        #[cfg(not(target_os = "macos"))]
        None
    }

    // The memory the device holds for its resources, where the backend
    // reports it: on Metal its allocated size; on Vulkan and Direct 3D 12
    // the blocks its allocator has reserved (memory freed inside a block
    // stays the device's until the whole block is). None on GL, whose
    // driver allocates each resource on its own.
    pub fn memory(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            self.allocated()
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.device
                .generate_allocator_report()
                .map(|r| r.total_reserved_bytes)
        }
    }

    pub fn wait(&self) -> Result<(), DeviceError> {
        let polled = self.device.poll(wgpu::PollType::wait_indefinitely());
        self.check()?;
        polled.map(|_| ()).map_err(|e| DeviceError(format!("{e}")))
    }

    pub fn check(&self) -> Result<(), DeviceError> {
        let h = self.health();
        if let Some(lost) = &h.lost {
            return Err(DeviceError(lost.clone()));
        }
        if let Some(error) = &h.error {
            return Err(DeviceError(error.clone()));
        }
        Ok(())
    }
}

// The device was lost or failed: the helper cannot go on.
#[derive(Debug)]
pub struct DeviceError(pub String);

// What a request failed of: the device, or anything else.
#[derive(Debug)]
pub enum Failure {
    Device(String),
    // A shots request cancelled before its next shot.
    Cancelled,
    Other(String),
}

impl From<String> for Failure {
    fn from(s: String) -> Failure {
        Failure::Other(s)
    }
}

impl From<&str> for Failure {
    fn from(s: &str) -> Failure {
        Failure::Other(s.to_string())
    }
}

impl From<DeviceError> for Failure {
    fn from(e: DeviceError) -> Failure {
        Failure::Device(e.0)
    }
}

// Instances in buffers of at most `per_buffer` each, with lazily cached
// bind groups (invalidated whenever `buffers` is mutated in place).
pub struct Batches {
    pub buffers: Vec<(wgpu::Buffer, u32)>,
    pub bytes: u64,
    pub(crate) groups: Mutex<Vec<Option<wgpu::BindGroup>>>,
}

// A storage buffer of quads of `size` bytes, written by `fill` (given a
// writer of bytes at an offset) before the GPU reads it. Mapped at creation
// as a rule; on WARP (Direct3D 12's software adapter) a buffer in cached CPU
// memory instead (warp.rs: wgpu's upload memory is write-combined, which
// WARP reads at a few MB a second, so the copy of a 2 million block world's
// quads took 16 s before its first picture).
pub fn quads_usage(gpu: &Gpu) -> wgpu::BufferUsages {
    if gpu.direct {
        QUADS | wgpu::BufferUsages::MAP_WRITE
    } else {
        QUADS
    }
}

pub fn quads_buffer(gpu: &Gpu, size: u64, label: &str, fill: crate::gpu::Fill) -> wgpu::Buffer {
    #[cfg(windows)]
    if gpu.info.backend == wgpu::Backend::Dx12 && gpu.info.device_type == wgpu::DeviceType::Cpu {
        return crate::warp::quads_buffer(gpu, size, label, fill);
    }
    let usage = quads_usage(gpu);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: true,
    });
    {
        let mut view = buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("a buffer mapped at creation");
        fill(&mut |at, data| view.slice(at..at + data.len()).copy_from_slice(data));
    }
    buffer.unmap();
    buffer
}

// One coalesced staging buffer + its buffer-to-buffer copy descriptors, built
// with zero `queue.submit()` so the next frame's `CommandEncoder` can prepend
// the blits directly before compute culling and rendering.
pub struct PendingUpload {
    pub staging: wgpu::Buffer,
    pub copies: Vec<(wgpu::Buffer, u64, u64, u64)>,
}

impl PendingUpload {
    pub fn record(&self, encoder: &mut wgpu::CommandEncoder) {
        for (dst, src_off, dst_off, len) in &self.copies {
            encoder.copy_buffer_to_buffer(&self.staging, *src_off, dst, *dst_off, *len);
        }
    }
}

pub fn build_pending_upload(
    gpu: &Gpu,
    writes: &[(&wgpu::Buffer, u64, &[u8])],
) -> Option<PendingUpload> {
    let mut total_bytes = 0u64;
    for &(_, _, data) in writes {
        if !data.is_empty() {
            total_bytes += (data.len() as u64).div_ceil(4) * 4;
        }
    }
    if total_bytes == 0 {
        return None;
    }
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("live patch staging"),
        size: total_bytes,
        usage: wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: true,
    });
    let mut copies: Vec<(wgpu::Buffer, u64, u64, u64)> = Vec::with_capacity(writes.len());
    {
        let mut view = staging
            .slice(..)
            .get_mapped_range_mut()
            .expect("staging mapped at creation");
        let mut src_off = 0u64;
        for &(buf, dst_off, data) in writes {
            if data.is_empty() {
                continue;
            }
            let len = data.len() as u64;
            let start = src_off as usize;
            view.slice(start..start + data.len()).copy_from_slice(data);
            copies.push((buf.clone(), src_off, dst_off, len));
            src_off += len.div_ceil(4) * 4;
        }
    }
    staging.unmap();
    Some(PendingUpload { staging, copies })
}

pub fn record_pending_uploads(
    encoder: &mut wgpu::CommandEncoder,
    pending: &mut Vec<PendingUpload>,
) {
    if pending.is_empty() {
        return;
    }
    for u in pending.drain(..) {
        u.record(encoder);
    }
}

pub fn flush_pending_uploads(gpu: &Gpu, pending: &mut Vec<PendingUpload>) {
    if pending.is_empty() {
        return;
    }
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    record_pending_uploads(&mut encoder, pending);
    gpu.queue.submit([encoder.finish()]);
}

// Immediate single-allocation coalesced staging upload (used when no frame
// command encoder will follow immediately).
pub fn flush_staged_writes(gpu: &Gpu, writes: &[(&wgpu::Buffer, u64, &[u8])]) {
    if let Some(upload) = build_pending_upload(gpu, writes) {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        upload.record(&mut encoder);
        gpu.queue.submit([encoder.finish()]);
    }
}

// A function writing a buffer's bytes through a writer of bytes at an offset.
pub type Fill<'a> = &'a mut dyn FnMut(&mut dyn FnMut(usize, &[u8]));

// What a buffer of quads is used as.
pub const QUADS: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE
    .union(wgpu::BufferUsages::COPY_SRC)
    .union(wgpu::BufferUsages::COPY_DST);

impl Batches {
    pub fn new(buffers: Vec<(wgpu::Buffer, u32)>, bytes: u64) -> Batches {
        Batches {
            buffers,
            bytes,
            groups: Mutex::new(Vec::new()),
        }
    }

    pub fn invalidate_groups(&self) {
        self.groups.lock().unwrap().clear();
    }

    pub fn per_buffer(gpu: &Gpu) -> usize {
        (gpu.device
            .limits()
            .max_storage_buffer_binding_size
            .min(BATCH_BYTES) as usize
            / INSTANCE_BYTES)
            .max(1)
    }

    // `count` instances from `items`, written straight into buffers.
    pub fn upload_iter<'a>(
        gpu: &Gpu,
        count: usize,
        items: impl Iterator<Item = &'a Instance>,
        label: &str,
    ) -> Batches {
        let per_buffer = Batches::per_buffer(gpu);
        let mut items = items;
        let mut buffers = Vec::new();
        let mut bytes = 0;
        let mut left = count;
        while left > 0 {
            let n = left.min(per_buffer);
            let size = (n * INSTANCE_BYTES) as u64;
            let buffer = quads_buffer(gpu, size, label, &mut |write| {
                // Through a small piece: the buffer's memory is written, never read.
                let mut piece: Vec<Instance> = Vec::with_capacity(8192);
                let mut at = 0usize;
                for k in 0..n {
                    piece.push(*items.next().expect("as many instances as counted"));
                    if piece.len() == piece.capacity() || k + 1 == n {
                        let data: &[u8] = bytemuck::cast_slice(&piece);
                        write(at, data);
                        at += data.len();
                        piece.clear();
                    }
                }
            });
            bytes += size;
            buffers.push((buffer, n as u32));
            left -= n;
        }
        Batches::new(buffers, bytes)
    }

    pub fn upload(gpu: &Gpu, instances: &[Instance], label: &str) -> Batches {
        Batches::upload_iter(gpu, instances.len(), instances.iter(), label)
    }
}

// Compact 16-byte UnitQuads + matching 8-byte NightLights in bounded buffers,
// with lazily cached bind groups invalidated whenever buffers change or the
// scene's section table buffer reallocates.
pub struct UnitBatches {
    pub buffers: Vec<(wgpu::Buffer, wgpu::Buffer, u32)>,
    pub bytes: u64,
    pub(crate) groups: Mutex<(u64, Vec<Option<wgpu::BindGroup>>)>,
}

impl UnitBatches {
    pub fn new(buffers: Vec<(wgpu::Buffer, wgpu::Buffer, u32)>, bytes: u64) -> UnitBatches {
        UnitBatches {
            buffers,
            bytes,
            groups: Mutex::new((0, Vec::new())),
        }
    }

    pub fn invalidate_groups(&self) {
        self.groups.lock().unwrap().1.clear();
    }

    pub fn per_buffer(gpu: &Gpu) -> usize {
        (gpu.device
            .limits()
            .max_storage_buffer_binding_size
            .min(BATCH_BYTES) as usize
            / UNIT_QUAD_BYTES)
            .max(1)
    }
}

pub(crate) fn draw_indexed_quads(
    pass: &mut wgpu::RenderPass,
    first_quad: u32,
    count: u32,
    instance: u32,
) {
    let mut at = first_quad;
    let mut rem = count;
    while rem > 0 {
        let chunk = rem.min(INDEX_CHUNK_QUADS);
        pass.draw_indexed(0..chunk * 6, (at * 4) as i32, instance..instance + 1);
        at += chunk;
        rem -= chunk;
    }
}

fn make_quad_index_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    let mut indices = Vec::with_capacity(INDEX_CHUNK_QUADS as usize * 6);
    for q in 0..INDEX_CHUNK_QUADS {
        let b = q * 4;
        indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    let data: &[u8] = bytemuck::cast_slice(&indices);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("quad indices"),
        size: data.len() as u64,
        usage: wgpu::BufferUsages::INDEX,
        mapped_at_creation: true,
    });
    buffer
        .slice(..)
        .get_mapped_range_mut()
        .expect("mapped at creation")
        .copy_from_slice(data);
    buffer.unmap();
    buffer
}

pub(crate) struct AtlasBinding {
    pub(crate) group: wgpu::BindGroup,
    pub(crate) unit_group: Option<wgpu::BindGroup>,
    bytes: u64,
}

fn bind_atlas(
    gpu: &Gpu,
    atlas_layout: &wgpu::BindGroupLayout,
    unit_atlas_layout: Option<&wgpu::BindGroupLayout>,
    atlas: &Atlas,
    label: &str,
) -> AtlasBinding {
    let device = &gpu.device;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: atlas.side,
            height: atlas.side,
            depth_or_array_layers: 1,
        },
        mip_level_count: atlas.levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut bytes = 0;
    for (level, data) in atlas.levels.iter().enumerate() {
        let side = atlas.side >> level;
        bytes += data.len() as u64;
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: Some(side),
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }
    // The block atlas: NEAREST within a level, LINEAR between levels,
    // repeating; the entity atlas: NEAREST, clamped, one level.
    let address = if atlas.mipmapped {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    };
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: if atlas.mipmapped {
            wgpu::MipmapFilterMode::Linear
        } else {
            wgpu::MipmapFilterMode::Nearest
        },
        address_mode_u: address,
        address_mode_v: address,
        ..Default::default()
    });
    let tint_offset = atlas.material_rects.len().max(1);
    let info = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("atlas info"),
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue.write_buffer(
        &info,
        0,
        bytemuck::cast_slice(&[atlas.pixel[0], atlas.pixel[1], tint_offset as f32, 0.0]),
    );
    let view = texture.create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: atlas_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: info.as_entire_binding(),
            },
        ],
    });
    let unit_group = unit_atlas_layout.map(|ul| {
        let mut table: Vec<[f32; 4]> =
            Vec::with_capacity(tint_offset + atlas.tints.len().max(1));
        if atlas.material_rects.is_empty() {
            table.push([0.0; 4]);
        } else {
            table.extend_from_slice(&atlas.material_rects);
        }
        if atlas.tints.is_empty() {
            table.push([1.0; 4]);
        } else {
            table.extend_from_slice(&atlas.tints);
        }
        let data: &[u8] = bytemuck::cast_slice(&table);
        bytes += data.len() as u64;
        let table_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("atlas table"),
            size: data.len() as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: true,
        });
        table_buf
            .slice(..)
            .get_mapped_range_mut()
            .expect("mapped at creation")
            .copy_from_slice(data);
        table_buf.unmap();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("unit atlas"),
            layout: ul,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: info.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: table_buf.as_entire_binding(),
                },
            ],
        })
    });
    AtlasBinding {
        group,
        unit_group,
        bytes,
    }
}

pub struct Renderer {
    sky: wgpu::RenderPipeline,
    unit_solid: wgpu::RenderPipeline,
    unit_cutout: wgpu::RenderPipeline,
    blocks: wgpu::RenderPipeline,
    ordered: wgpu::RenderPipeline,
    pub(crate) ordered_layout: wgpu::BindGroupLayout,
    solid: wgpu::RenderPipeline,
    surface: std::sync::OnceLock<wgpu::RenderPipeline>,
    pub(crate) module: wgpu::ShaderModule,
    pub(crate) layout: wgpu::PipelineLayout,
    pub(crate) unit_layout: wgpu::PipelineLayout,
    ordered_pipeline_layout: wgpu::PipelineLayout,
    sky_layout: wgpu::PipelineLayout,
    pub(crate) scene_layout: wgpu::BindGroupLayout,
    down: wgpu::RenderPipeline,
    down_layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    scene_group: wgpu::BindGroup,
    pub(crate) block_atlas: AtlasBinding,
    pub(crate) entity_atlas: std::sync::OnceLock<AtlasBinding>,
    atlas_layout: wgpu::BindGroupLayout,
    pub(crate) unit_atlas_layout: wgpu::BindGroupLayout,
    pub(crate) quads_layout: wgpu::BindGroupLayout,
    pub(crate) unit_quads_layout: wgpu::BindGroupLayout,
    pub(crate) quad_indices: wgpu::Buffer,
    device: wgpu::Device,
    targets: Mutex<Vec<Targets>>,
}

// see_build's scene pipelines for one colour format and sample count: the
// shots' (COLOR, SAMPLES) and the live view's (Bgra8Unorm; one sample on a
// software adapter).
pub struct ScenePipelines {
    pub sky: wgpu::RenderPipeline,
    pub unit_solid: wgpu::RenderPipeline,
    pub unit_cutout: wgpu::RenderPipeline,
    pub blocks: wgpu::RenderPipeline,
    pub ordered: wgpu::RenderPipeline,
    pub solid: wgpu::RenderPipeline,
}

// The textures and buffer one picture size draws into, kept for the next
// picture of that size (the two sizes used last, least recently used
// first).
struct Targets {
    key: (u32, u32, u32),
    ms: wgpu::TextureView,
    big: wgpu::TextureView,
    depth: wgpu::TextureView,
    small: wgpu::Texture,
    down_group: wgpu::BindGroup,
    readback: wgpu::Buffer,
    padded: u32,
}

fn texture(
    gpu: &Gpu,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

// see_build's scene pipelines. deepslate's state (Renderer.initialize):
// depth LEQUAL, blending SRC_ALPHA, ONE_MINUS_SRC_ALPHA on colour and alpha
// alike, back faces culled, counter-clockwise front faces. The page's solid
// entities draw with blending off.
#[allow(clippy::too_many_arguments)]
fn scene_pipelines(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    sky_layout: &wgpu::PipelineLayout,
    unit_layout: &wgpu::PipelineLayout,
    layout: &wgpu::PipelineLayout,
    ordered_layout: &wgpu::PipelineLayout,
    target: wgpu::TextureFormat,
    samples: u32,
    [unit_vs, unit_solid_fs, unit_cutout_fs, quad, ordered]: [&str; 5],
    opaque_alpha: bool,
) -> ScenePipelines {
    let blend = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: if opaque_alpha {
                wgpu::BlendFactor::One
            } else {
                wgpu::BlendFactor::SrcAlpha
            },
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    };
    let depth = |write: bool, compare: wgpu::CompareFunction| {
        Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias: Default::default(),
        })
    };
    let pipeline = |lay: &wgpu::PipelineLayout,
                    label: &str,
                    vs: &str,
                    fs: &str,
                    blend: Option<wgpu::BlendState>,
                    depth: Option<wgpu::DepthStencilState>,
                    cull: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(lay),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: cull.then_some(wgpu::Face::Back),
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: depth,
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    ScenePipelines {
        sky: pipeline(
            sky_layout,
            "sky",
            "vs_sky",
            "fs_sky",
            None,
            depth(false, wgpu::CompareFunction::Equal),
            false,
        ),
        unit_solid: pipeline(
            unit_layout,
            "unit solid quads",
            unit_vs,
            unit_solid_fs,
            None,
            depth(true, wgpu::CompareFunction::GreaterEqual),
            true,
        ),
        unit_cutout: pipeline(
            unit_layout,
            "unit cutout quads",
            unit_vs,
            unit_cutout_fs,
            None,
            depth(true, wgpu::CompareFunction::GreaterEqual),
            true,
        ),
        blocks: pipeline(
            layout,
            "quads",
            quad,
            "fs_quad",
            Some(blend),
            depth(true, wgpu::CompareFunction::GreaterEqual),
            true,
        ),
        ordered: pipeline(
            ordered_layout,
            "translucent quads",
            ordered,
            "fs_quad",
            Some(blend),
            depth(true, wgpu::CompareFunction::GreaterEqual),
            true,
        ),
        solid: pipeline(
            layout,
            "solid entities",
            quad,
            "fs_quad",
            None,
            depth(true, wgpu::CompareFunction::GreaterEqual),
            true,
        ),
    }
}

impl Renderer {
    pub fn new(gpu: &Gpu, block_atlas: &Atlas, target: wgpu::TextureFormat) -> Renderer {
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("see_build"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let down_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("down"),
            source: wgpu::ShaderSource::Wgsl(include_str!("down.wgsl").into()),
        });
        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });
        let storage_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("atlas"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(2, wgpu::ShaderStages::VERTEX_FRAGMENT),
            ],
        });
        let unit_atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("unit atlas"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(2, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let quads_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("quads"),
            entries: &[storage_entry(0)],
        });
        let unit_quads_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("unit quads"),
            entries: &[2u32, 3, 4].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }),
        });
        // The translucent quads and their order for the shot's camera.
        let ordered_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ordered quads"),
            entries: &[storage_entry(0), storage_entry(1)],
        });
        let down_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("down"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                uniform_entry(1, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[
                Some(&scene_layout),
                Some(&atlas_layout),
                Some(&quads_layout),
            ],
            immediate_size: 0,
        });
        let unit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[
                Some(&scene_layout),
                Some(&unit_atlas_layout),
                Some(&unit_quads_layout),
            ],
            immediate_size: 0,
        });
        let ordered_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[
                    Some(&scene_layout),
                    Some(&atlas_layout),
                    Some(&ordered_layout),
                ],
                immediate_size: 0,
            });
        let down_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&down_layout)],
            immediate_size: 0,
        });
        let sky_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&scene_layout)],
            immediate_size: 0,
        });
        let ScenePipelines {
            sky,
            unit_solid,
            unit_cutout,
            blocks,
            ordered,
            solid,
        } = scene_pipelines(
            device,
            &module,
            &sky_layout,
            &unit_layout,
            &layout,
            &ordered_pipeline_layout,
            target,
            SAMPLES,
            ["vs_unit_quad", "fs_solid_day", "fs_cutout_day", "vs_quad", "vs_ordered"],
            false,
        );
        let down = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("down"),
            layout: Some(&down_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &down_module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &down_module,
                entry_point: Some("fs_down"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &scene_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        let block_atlas = bind_atlas(
            gpu,
            &atlas_layout,
            Some(&unit_atlas_layout),
            block_atlas,
            "block atlas",
        );
        let quad_indices = make_quad_index_buffer(device);
        Renderer {
            sky,
            unit_solid,
            unit_cutout,
            blocks,
            ordered,
            ordered_layout,
            solid,
            surface: std::sync::OnceLock::new(),
            module,
            layout,
            unit_layout,
            ordered_pipeline_layout,
            sky_layout,
            scene_layout,
            down,
            down_layout,
            uniforms,
            scene_group,
            block_atlas,
            entity_atlas: std::sync::OnceLock::new(),
            atlas_layout,
            unit_atlas_layout,
            quads_layout,
            unit_quads_layout,
            quad_indices,
            device: gpu.device.clone(),
            targets: Mutex::new(Vec::new()),
        }
    }

    // The live view's scene pipelines: dedicated day (zero night overhead, no
    // group 3) and night (binding the lightmap textures at group 3) pipelines
    // for `format` and `samples`.
    pub fn live_pipelines(
        &self,
        gpu: &Gpu,
        module: &wgpu::ShaderModule,
        night: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        samples: u32,
    ) -> (ScenePipelines, ScenePipelines) {
        let day = scene_pipelines(
            &gpu.device,
            module,
            &self.sky_layout,
            &self.unit_layout,
            &self.layout,
            &self.ordered_pipeline_layout,
            format,
            samples,
            ["vs_unit_quad", "fs_solid_day", "fs_cutout_day", "vs_quad", "vs_ordered"],
            true,
        );
        let layout = |atlas: &wgpu::BindGroupLayout, quads: &wgpu::BindGroupLayout| {
            gpu.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: &[
                        Some(&self.scene_layout),
                        Some(atlas),
                        Some(quads),
                        Some(night),
                    ],
                    immediate_size: 0,
                })
        };
        let night_pipes = scene_pipelines(
            &gpu.device,
            module,
            &self.sky_layout,
            &layout(&self.unit_atlas_layout, &self.unit_quads_layout),
            &layout(&self.atlas_layout, &self.quads_layout),
            &layout(&self.atlas_layout, &self.ordered_layout),
            format,
            samples,
            ["vs_unit_quad_night", "fs_solid", "fs_cutout", "vs_quad_night", "vs_ordered_night"],
            true,
        );
        (day, night_pipes)
    }

    // The entity atlas on the GPU, uploaded the first time a picture draws
    // an entity.
    pub fn entity_atlas(&self, gpu: &Gpu, atlas: &Atlas) {
        if self.entity_atlas.get().is_none() {
            let _ = self.entity_atlas.set(bind_atlas(
                gpu,
                &self.atlas_layout,
                None,
                atlas,
                "entity atlas",
            ));
        }
    }

    // Each buffer of quads bound (via cached bind group) and drawn as four
    // indexed vertices a quad.
    pub(crate) fn draw_batches(&self, pass: &mut wgpu::RenderPass, batches: &Batches) {
        let mut groups = batches.groups.lock().unwrap();
        if groups.len() < batches.buffers.len() {
            groups.resize_with(batches.buffers.len(), || None);
        }
        for (i, (buffer, count)) in batches.buffers.iter().enumerate() {
            if *count == 0 {
                continue;
            }
            let group = groups[i].get_or_insert_with(|| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("quads"),
                    layout: &self.quads_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    }],
                })
            });
            pass.set_bind_group(2, &*group, &[]);
            draw_indexed_quads(pass, 0, *count, 0);
        }
    }

    // Specific (buffer, first_quad, count) runs drawn using cached bind groups,
    // rebinding only when the buffer index changes.
    pub(crate) fn draw_runs(
        &self,
        pass: &mut wgpu::RenderPass,
        batches: &Batches,
        runs: &[(usize, u32, u32)],
    ) {
        if runs.is_empty() {
            return;
        }
        let mut groups = batches.groups.lock().unwrap();
        if groups.len() < batches.buffers.len() {
            groups.resize_with(batches.buffers.len(), || None);
        }
        let mut bound: Option<usize> = None;
        for &(buffer, first, count) in runs {
            if count == 0 {
                continue;
            }
            if bound != Some(buffer) {
                let group = groups[buffer].get_or_insert_with(|| {
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("quads"),
                        layout: &self.quads_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: batches.buffers[buffer].0.as_entire_binding(),
                        }],
                    })
                });
                pass.set_bind_group(2, &*group, &[]);
                bound = Some(buffer);
            }
            draw_indexed_quads(pass, first, count, 0);
        }
    }

    pub(crate) fn bind_unit_buffer(
        &self,
        pass: &mut wgpu::RenderPass,
        batches: &UnitBatches,
        buffer: usize,
        sections: &wgpu::Buffer,
        sections_version: u64,
    ) {
        let mut guard = batches.groups.lock().unwrap();
        if guard.0 != sections_version {
            guard.1.clear();
            guard.0 = sections_version;
        }
        if guard.1.len() < batches.buffers.len() {
            guard.1.resize_with(batches.buffers.len(), || None);
        }
        let (qbuf, lbuf, _) = &batches.buffers[buffer];
        let group = guard.1[buffer].get_or_insert_with(|| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("unit quads"),
                layout: &self.unit_quads_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: qbuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: lbuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: sections.as_entire_binding(),
                    },
                ],
            })
        });
        pass.set_bind_group(2, &*group, &[]);
    }

    pub(crate) fn bind_unit_buffer_compute(
        &self,
        pass: &mut wgpu::ComputePass,
        slot: u32,
        batches: &UnitBatches,
        buffer: usize,
        sections: &wgpu::Buffer,
        sections_version: u64,
    ) {
        let mut guard = batches.groups.lock().unwrap();
        if guard.0 != sections_version {
            guard.1.clear();
            guard.0 = sections_version;
        }
        if guard.1.len() < batches.buffers.len() {
            guard.1.resize_with(batches.buffers.len(), || None);
        }
        let (qbuf, lbuf, _) = &batches.buffers[buffer];
        let group = guard.1[buffer].get_or_insert_with(|| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("unit quads"),
                layout: &self.unit_quads_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: qbuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: lbuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: sections.as_entire_binding(),
                    },
                ],
            })
        });
        pass.set_bind_group(slot, &*group, &[]);
    }

    pub(crate) fn draw_unit_runs(
        &self,
        pass: &mut wgpu::RenderPass,
        batches: &UnitBatches,
        sections: &wgpu::Buffer,
        sections_version: u64,
        runs: &[(usize, u32, u32)],
    ) {
        if runs.is_empty() {
            return;
        }
        let mut bound: Option<usize> = None;
        for &(buffer, first, count) in runs {
            if count == 0 {
                continue;
            }
            if bound != Some(buffer) {
                self.bind_unit_buffer(pass, batches, buffer, sections, sections_version);
                bound = Some(buffer);
            }
            draw_indexed_quads(pass, first, count, 0);
        }
    }

    pub(crate) fn draw_ordered(&self, pass: &mut wgpu::RenderPass, translucent: &Ordered) {
        if translucent.runs.is_empty() {
            return;
        }
        let mut groups = translucent.groups.lock().unwrap();
        if groups.len() < translucent.batches.buffers.len() {
            groups.resize_with(translucent.batches.buffers.len(), || None);
        }
        let mut bound: Option<usize> = None;
        for &(buffer, first, count) in &translucent.runs {
            if count == 0 {
                continue;
            }
            if bound != Some(buffer) {
                let group = groups[buffer].get_or_insert_with(|| {
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("ordered quads"),
                        layout: &self.ordered_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: translucent.batches.buffers[buffer].0.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: translucent.order.as_entire_binding(),
                            },
                        ],
                    })
                });
                pass.set_bind_group(2, &*group, &[]);
                bound = Some(buffer);
            }
            draw_indexed_quads(pass, first, count, 0);
        }
    }

    // The bytes of one picture size's targets: the readback alone, or with
    // `all` also the resolved supersampled picture, the picture, and the
    // multisampled colour and depth where the adapter does not keep them in
    // tile memory (store.rs, Counting).
    fn size_bytes(gpu: &Gpu, (w, h, supersample): (u32, u32, u32), all: bool) -> u64 {
        let readback = ((w * 4).div_ceil(256) * 256 * h) as u64;
        if !all {
            return readback;
        }
        let multisampled = if gpu.adapter.get_info().transient_saves_memory == Some(true) {
            0
        } else {
            SAMPLES as u64 * 8
        };
        let (bw, bh) = ((w * supersample) as u64, (h * supersample) as u64);
        bw * bh * (4 + multisampled) + (w * h * 4) as u64 + readback
    }

    // The bytes of the picture targets the given sizes would make (those
    // not kept): their readbacks, or with `all` all of them.
    pub fn new_targets_bytes(
        &self,
        gpu: &Gpu,
        sizes: &[(u32, u32)],
        supersample: u32,
        all: bool,
    ) -> u64 {
        let list = self.targets.lock().unwrap();
        let mut seen: Vec<(u32, u32)> = Vec::new();
        let mut bytes = 0;
        for &(w, h) in sizes {
            if seen.contains(&(w, h)) || list.iter().any(|t| t.key == (w, h, supersample)) {
                continue;
            }
            seen.push((w, h));
            bytes += Renderer::size_bytes(gpu, (w, h, supersample), all);
        }
        bytes
    }

    // The bytes of the picture targets kept: their readbacks, or with `all`
    // all of them.
    pub fn kept_targets_bytes(&self, gpu: &Gpu, all: bool) -> u64 {
        let list = self.targets.lock().unwrap();
        list.iter()
            .map(|t| Renderer::size_bytes(gpu, t.key, all))
            .sum()
    }

    // Lets the targets of the picture size drawn longest ago go (a large
    // shot's are 519 MB, or 82 MB where multisampled targets stay in tile
    // memory): made again by the next picture of that size. False when none
    // are kept.
    pub fn release_oldest_targets(&self) -> bool {
        let mut list = self.targets.lock().unwrap();
        if list.is_empty() {
            return false;
        }
        list.remove(0);
        true
    }

    pub fn atlas_bytes(&self) -> u64 {
        self.block_atlas.bytes + self.entity_atlas.get().map_or(0, |a| a.bytes)
    }

    fn write_uniforms(&self, gpu: &Gpu, frame: &Frame, fog: [f32; 2]) {
        let log_depth = 2.0 / (MAX_CAMERA_DISTANCE + 1.0).log2();
        let vp = crate::camera::multiply(&crate::camera::reverse_z(&frame.proj), &frame.view);
        let u = Uniforms {
            vp: to_f32(&vp),
            sky_unproject: to_f32(&frame.sky_unproject),
            eye: [
                frame.eye[0] as f32,
                frame.eye[1] as f32,
                frame.eye[2] as f32,
                0.0,
            ],
            view_z_row: [
                -frame.view[2] as f32,
                -frame.view[6] as f32,
                -frame.view[10] as f32,
                -frame.view[14] as f32,
            ],
            fog_color: FOG_COLOR,
            params: [
                log_depth as f32,
                if frame.ortho { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
            fog: [fog[0], fog[1], 0.0, 0.0],
        };
        gpu.queue
            .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
    }

    fn targets(&self, gpu: &Gpu, width: u32, height: u32, supersample: u32) -> usize {
        let mut list = self.targets.lock().unwrap();
        let key = (width, height, supersample);
        if let Some(i) = list.iter().position(|t| t.key == key) {
            let t = list.remove(i);
            list.push(t);
            return list.len() - 1;
        }
        let (bw, bh) = (width * supersample, height * supersample);
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        // The multisampled colour and depth live within the scene pass (on
        // Apple's GPUs in tile memory, taking no memory); the pass resolves
        // into `big`.
        let transient = attachment | wgpu::TextureUsages::TRANSIENT_ATTACHMENT;
        let ms =
            texture(gpu, "ms", bw, bh, COLOR, SAMPLES, transient).create_view(&Default::default());
        let big = texture(
            gpu,
            "big",
            bw,
            bh,
            COLOR,
            1,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        let depth = texture(gpu, "depth", bw, bh, DEPTH, SAMPLES, transient)
            .create_view(&Default::default());
        let small = texture(
            gpu,
            "small",
            width,
            height,
            COLOR,
            1,
            attachment | wgpu::TextureUsages::COPY_SRC,
        );
        let factor = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("factor"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&factor, 0, bytemuck::cast_slice(&[supersample, 0, 0, 0]));
        let down_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.down_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&big),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: factor.as_entire_binding(),
                },
            ],
        });
        let padded = (width * 4).div_ceil(256) * 256;
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (padded * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        if list.len() >= 2 {
            list.remove(0);
        }
        list.push(Targets {
            key,
            ms,
            big,
            depth,
            small,
            down_group,
            readback,
            padded,
        });
        list.len() - 1
    }

    // The scene pass into a picture size's targets: cleared, then the sky
    // (from `Upto::Sky`), then blocks and entities (`Upto::All`), resolved
    // into `big` by the hardware. Where a pixel's samples are alike (every
    // flat colour) the resolve is exact on every adapter; on an edge,
    // adapters may round the average of its samples a level apart (within
    // the across-backends thresholds over the verifier's pictures). Storing
    // the samples for the downscale to resolve instead cost a 2 million
    // block world's shot 4 to 9 ms on the M3 (its samples written out of
    // tile memory and read back).
    fn record_scene(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        t: &Targets,
        draws: &Draws,
        upto: Upto,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("picture"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &t.ms,
                depth_slice: None,
                resolve_target: Some(&t.big),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &t.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        if upto == Upto::Clear {
            return;
        }
        pass.set_index_buffer(self.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(0, &self.scene_group, &[]);
        if upto == Upto::Sky {
            pass.set_pipeline(&self.sky);
            pass.draw(0..3, 0..1);
            return;
        }
        let unit_atlas = self
            .block_atlas
            .unit_group
            .as_ref()
            .expect("block atlas has unit table");
        if let Some(unit) = &draws.unit {
            let has_solid = unit.solid_runs.iter().any(|r| !r.is_empty())
                || unit.solid_from_cutout_runs.iter().any(|r| !r.is_empty());
            if has_solid {
                pass.set_bind_group(1, unit_atlas, &[]);
                pass.set_pipeline(&self.unit_solid);
                for d in 0..6 {
                    self.draw_unit_runs(
                        &mut pass,
                        unit.solid[d],
                        unit.sections,
                        unit.sections_version,
                        &unit.solid_runs[d],
                    );
                }
                for d in 0..6 {
                    self.draw_unit_runs(
                        &mut pass,
                        unit.cutout[d],
                        unit.sections,
                        unit.sections_version,
                        &unit.solid_from_cutout_runs[d],
                    );
                }
            }
            let has_cutout = unit.cutout_runs.iter().any(|r| !r.is_empty())
                || unit.cutout_inner_runs.iter().any(|r| !r.is_empty());
            if has_cutout {
                pass.set_bind_group(1, unit_atlas, &[]);
                pass.set_pipeline(&self.unit_cutout);
                for d in 0..6 {
                    self.draw_unit_runs(
                        &mut pass,
                        unit.cutout[d],
                        unit.sections,
                        unit.sections_version,
                        &unit.cutout_runs[d],
                    );
                }
                for d in 0..6 {
                    self.draw_unit_runs(
                        &mut pass,
                        unit.cutout_inner[d],
                        unit.sections,
                        unit.sections_version,
                        &unit.cutout_inner_runs[d],
                    );
                }
            }
        }
        pass.set_pipeline(&self.sky);
        pass.draw(0..3, 0..1);
        pass.set_bind_group(1, &self.block_atlas.group, &[]);
        pass.set_pipeline(&self.blocks);
        if let Some(runs) = &draws.block_runs {
            if let Some((first, rest)) = draws.blocks.split_first() {
                self.draw_runs(&mut pass, first, runs);
                for batches in rest {
                    self.draw_batches(&mut pass, batches);
                }
            }
        } else {
            for batches in &draws.blocks {
                self.draw_batches(&mut pass, batches);
            }
        }
        if let Some(translucent) = &draws.translucent {
            pass.set_pipeline(&self.ordered);
            self.draw_ordered(&mut pass, translucent);
        }
        if draws.solid.is_some() || draws.behind.is_some() {
            pass.set_bind_group(
                1,
                &self
                    .entity_atlas
                    .get()
                    .expect("the entity atlas is uploaded before entities are drawn")
                    .group,
                &[],
            );
        }
        if let Some(solid) = draws.solid {
            pass.set_pipeline(&self.solid);
            self.draw_batches(&mut pass, solid);
        }
        if let Some(behind) = &draws.behind {
            pass.set_pipeline(&self.blocks);
            self.draw_batches(&mut pass, behind);
        }
    }

    // The supersampled picture scaled down into `small`, and copied out.
    fn record_down(&self, encoder: &mut wgpu::CommandEncoder, t: &Targets) {
        let small_view = t.small.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("down"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &small_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.down);
        pass.set_bind_group(0, &t.down_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn record_copy(&self, encoder: &mut wgpu::CommandEncoder, t: &Targets) {
        let (width, height) = (t.key.0, t.key.1);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &t.small,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &t.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(t.padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    fn read_out(&self, gpu: &Gpu, t: &Targets) -> Result<Vec<u8>, DeviceError> {
        let (width, height) = (t.key.0, t.key.1);
        let slice = t.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        gpu.wait()?;
        let row = (width * 4) as usize;
        let mut out = Vec::with_capacity(row * height as usize);
        {
            let data = slice
                .get_mapped_range()
                .map_err(|e| DeviceError(format!("{e:?}")))?;
            if t.padded as usize == row {
                out.extend_from_slice(&data[..row * height as usize]);
            } else {
                for y in 0..height as usize {
                    out.extend_from_slice(
                        &data[y * t.padded as usize..y * t.padded as usize + row],
                    );
                }
            }
        }
        t.readback.unmap();
        Ok(out)
    }

    // One shot offscreen: drawn at `supersample` times the size with 4x
    // multisampling, scaled down on the GPU, read back as RGBA (alpha as
    // the page's drawing buffer holds it). `draws` are the scene's parts in
    // order.
    #[allow(clippy::too_many_arguments)]
    pub fn picture(
        &self,
        gpu: &Gpu,
        camera: &Camera,
        bounds: ([i32; 3], [i32; 3]),
        width: u32,
        height: u32,
        supersample: u32,
        draws: &Draws,
    ) -> Result<(Vec<u8>, PictureTimes), DeviceError> {
        let t0 = crate::now_ms();
        let (bw, bh) = (width * supersample, height * supersample);
        self.write_uniforms(
            gpu,
            &camera.frame(bw as f64 / bh as f64),
            fog_range(bounds.0, bounds.1),
        );
        let index = self.targets(gpu, width, height, supersample);
        let list = self.targets.lock().unwrap();
        let t = &list[index];
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.record_scene(&mut encoder, t, draws, Upto::All);
        self.record_down(&mut encoder, t);
        self.record_copy(&mut encoder, t);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait()?;
        let draw_ms = crate::now_ms() - t0;
        let t1 = crate::now_ms();
        let out = self.read_out(gpu, t)?;
        Ok((
            out,
            PictureTimes {
                draw_ms,
                readback_ms: crate::now_ms() - t1,
            },
        ))
    }

    // The same picture's work submitted and waited for one part at a time,
    // each part's milliseconds by name: where a picture's time goes (the
    // shot command's --phases). The picture is the same.
    #[allow(clippy::too_many_arguments)]
    pub fn phases(
        &self,
        gpu: &Gpu,
        camera: &Camera,
        bounds: ([i32; 3], [i32; 3]),
        width: u32,
        height: u32,
        supersample: u32,
        draws: &Draws,
    ) -> Result<(Vec<u8>, Phases), DeviceError> {
        let mut out = Vec::new();
        let mut t = crate::now_ms();
        let mut lap = |name: &'static str, out: &mut Vec<(&'static str, f64)>| {
            let now = crate::now_ms();
            out.push((name, crate::round2(now - t)));
            t = now;
        };
        let (bw, bh) = (width * supersample, height * supersample);
        self.write_uniforms(
            gpu,
            &camera.frame(bw as f64 / bh as f64),
            fog_range(bounds.0, bounds.1),
        );
        gpu.wait()?;
        lap("uniforms", &mut out);
        let index = self.targets(gpu, width, height, supersample);
        gpu.wait()?;
        lap("targets", &mut out);
        let list = self.targets.lock().unwrap();
        let targets = &list[index];
        for (name, upto) in [
            ("clear and resolve", Upto::Clear),
            ("sky", Upto::Sky),
            ("scene", Upto::All),
        ] {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            self.record_scene(&mut encoder, targets, draws, upto);
            gpu.queue.submit([encoder.finish()]);
            gpu.wait()?;
            lap(name, &mut out);
        }
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.record_down(&mut encoder, targets);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait()?;
        lap("downscale", &mut out);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.record_copy(&mut encoder, targets);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait()?;
        lap("copy", &mut out);
        let pixels = self.read_out(gpu, targets)?;
        lap("map", &mut out);
        Ok((pixels, out))
    }

    // The surface each pixel shows (view depth, normal axis code), one
    // sample a pixel at the shot's size: what coverage masks compare.
    pub fn surfaces(
        &self,
        gpu: &Gpu,
        camera: &Camera,
        bounds: ([i32; 3], [i32; 3]),
        width: u32,
        height: u32,
        blocks: &[&Batches],
    ) -> Result<Vec<[f32; 4]>, DeviceError> {
        self.write_uniforms(
            gpu,
            &camera.frame(width as f64 / height as f64),
            fog_range(bounds.0, bounds.1),
        );
        let target = texture(
            gpu,
            "surface",
            width,
            height,
            SURFACE,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            gpu,
            "surface depth",
            width,
            height,
            DEPTH,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let pipeline = self.surface.get_or_init(|| {
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("surface"),
                    layout: Some(&self.layout),
                    vertex: wgpu::VertexState {
                        module: &self.module,
                        entry_point: Some("vs_surface"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState {
                        cull_mode: Some(wgpu::Face::Back),
                        front_face: wgpu::FrontFace::Ccw,
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &self.module,
                        entry_point: Some("fs_surface"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: SURFACE,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let view = target.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("surfaces"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_index_buffer(self.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(0, &self.scene_group, &[]);
            pass.set_bind_group(1, &self.block_atlas.group, &[]);
            pass.set_pipeline(pipeline);
            for batches in blocks {
                self.draw_batches(&mut pass, batches);
            }
        }
        let padded = (width * 16).div_ceil(256) * 256;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("surface readback"),
            size: (padded * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.wait()?;
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| DeviceError(format!("{e:?}")))?;
        let mut out = Vec::with_capacity((width * height) as usize);
        for y in 0..height as usize {
            let row: &[f32] = bytemuck::cast_slice(
                &data[y * padded as usize..y * padded as usize + width as usize * 16],
            );
            out.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| [p[0], p[1], p[2], p[3]]),
            );
        }
        Ok(out)
    }
}

// Each part of a picture's work and its milliseconds.
pub type Phases = Vec<(&'static str, f64)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Upto {
    Clear,
    Sky,
    All,
}

// Compact unit-grid draws across the 6 cardinal directions (-Y,+Y,-Z,+Z,-X,+X).
pub struct UnitDraws<'a> {
    pub sections: &'a wgpu::Buffer,
    pub sections_version: u64,
    pub solid: [&'a UnitBatches; 6],
    pub solid_runs: [&'a [(usize, u32, u32)]; 6],
    // Distant cutout sections whose textures are 100% opaque at mip >= 2,
    // drawn from `cutout[d]` using the non-discard `unit_solid` pipeline.
    pub solid_from_cutout_runs: [&'a [(usize, u32, u32)]; 6],
    pub cutout: [&'a UnitBatches; 6],
    pub cutout_runs: [&'a [(usize, u32, u32)]; 6],
    pub cutout_inner: [&'a UnitBatches; 6],
    pub cutout_inner_runs: [&'a [(usize, u32, u32)]; 6],
}

// What one picture draws, in order: compact unit-grid blocks (solid -> sky ->
// cutout), remaining general blocks (block atlas), translucent blocks, the
// solid entity quads and the shot's blended and facing ones back to front
// (entity atlas).
pub struct Draws<'a> {
    pub unit: Option<UnitDraws<'a>>,
    pub hiz: Option<&'a crate::live::hiz::HizInputs>,
    pub blocks: Vec<&'a Batches>,
    // Optional frustum-culled (buffer, first_quad, count) runs for `blocks[0]`.
    pub block_runs: Option<&'a [(usize, u32, u32)]>,
    // The translucent block quads in the order for the shot's camera.
    pub translucent: Option<Ordered<'a>>,
    pub solid: Option<&'a Batches>,
    pub behind: Option<Batches>,
}

// Quads drawn in an order: `order` holds, run after run, indices into one
// of `batches`' buffers; each run is (buffer, first place in `order`,
// count).
pub struct Ordered<'a> {
    pub batches: &'a Batches,
    pub order: &'a wgpu::Buffer,
    pub groups: &'a Mutex<Vec<Option<wgpu::BindGroup>>>,
    pub runs: Vec<(usize, u32, u32)>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PictureTimes {
    pub draw_ms: f64,
    pub readback_ms: f64,
}

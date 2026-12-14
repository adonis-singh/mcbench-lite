// Per-Quad Temporal Conservative Reverse-Z Hi-Z Occlusion Culling + Workgroup
// Stream Compaction for unit-grid terrain (`solid` and mip>=2 promoted `sfc`).
//
// Pass 1: 1x Depth32Float depth-only prepass drawing ONLY the previous frame's
//         surviving visible quads (`prev_quad_ids` + `prev_indirect`, ~10
//         indirect calls), or all frustum-visible runs on frame 0 / after a
//         buffer layout change.
// Pass 2: Clean 2x2-min Reverse-Z Hi-Z mip pyramid.
// Pass 3: Per-quad compute frustum + tight 4x4-tap Hi-Z cull (+/-1 full-res
//         pixel border for 4x MSAA conservativeness) with workgroup prefix-sum
//         compaction into `cur_quad_ids` + `cur_indirect`.
// Pass 4: Main 4x MSAA pass draws only visible solid & sfc quads via
//         `draw_indexed_indirect` (zero CPU readback, zero pop-in, exact parity).

use crate::camera::to_f32;
use crate::gpu::{draw_indexed_quads, Gpu, Renderer, UnitBatches, DEPTH};
use crate::live::view::FORMAT;
use crate::store::CullScratch;

pub const SLOTS_PER_BATCH: u32 = 8;
pub const MAX_BATCH_QUADS: u32 = SLOTS_PER_BATCH * crate::gpu::INDEX_CHUNK_QUADS;
pub const HIZ_MIN_QUADS: u32 = 32_768;
const BATCH_PARAM_STRIDE: u64 = 256;

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct MipParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct CullUniforms {
    vp: [f32; 16],
    eye_ortho: [f32; 4],
    dims: [u32; 4],
    counts: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BatchParamsPadded {
    run_start: u32,
    run_end: u32,
    batch_id: u32,
    batch_base: u32,
    total_quads: u32,
    _pad: [u32; 59],
}

impl Default for BatchParamsPadded {
    fn default() -> Self {
        Self {
            run_start: 0,
            run_end: 0,
            batch_id: 0,
            batch_base: 0,
            total_quads: 0,
            _pad: [0; 59],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BatchDesc {
    pub is_sfc: bool,
    pub dir: usize,
    pub buf: usize,
    pub base: u32,
    pub max_quads: u32,
    pub run_start: u32,
    pub run_end: u32,
}

// Reusable CPU-side scratch built in O(runs) from `CullScratch`.
#[derive(Default)]
pub struct HizInputs {
    // [first_quad, prefix_start, prefix_end, 0]
    pub runs: Vec<[u32; 4]>,
    pub batches: Vec<BatchDesc>,
    pub batch_init: Vec<u32>,
    batch_params: Vec<BatchParamsPadded>,
    pub total_quads: u32,
    pub scene_key: (u64, u64),
}

impl HizInputs {
    pub fn from_cull(&mut self, cull: &CullScratch, scene_gen: u64, unit_layout_version: u64) {
        self.runs.clear();
        self.batches.clear();
        self.batch_init.clear();
        self.batch_params.clear();
        self.total_quads = 0;
        self.scene_key = (scene_gen, unit_layout_version);

        let mut push_dir = |is_sfc: bool, dir: usize, runs: &[(usize, u32, u32)]| {
            if runs.is_empty() {
                return;
            }
            let mut i = 0;
            while i < runs.len() {
                let buf = runs[i].0;
                let mut run_start = self.runs.len() as u32;
                let mut prefix = 0u32;
                let mut j = i;
                while j < runs.len() && runs[j].0 == buf {
                    let (_, mut off, mut count) = runs[j];
                    while count > 0 {
                        let room = MAX_BATCH_QUADS - prefix;
                        if room == 0 {
                            self.batches.push(BatchDesc {
                                is_sfc,
                                dir,
                                buf,
                                base: 0,
                                max_quads: prefix,
                                run_start,
                                run_end: self.runs.len() as u32,
                            });
                            run_start = self.runs.len() as u32;
                            prefix = 0;
                            continue;
                        }
                        let take = count.min(room);
                        self.runs.push([off, prefix, prefix + take, 0]);
                        prefix += take;
                        off += take;
                        count -= take;
                    }
                    j += 1;
                }
                if prefix > 0 {
                    self.batches.push(BatchDesc {
                        is_sfc,
                        dir,
                        buf,
                        base: 0,
                        max_quads: prefix,
                        run_start,
                        run_end: self.runs.len() as u32,
                    });
                }
                i = j;
            }
        };

        for d in 0..6 {
            push_dir(false, d, &cull.solid_runs[d]);
        }
        for d in 0..6 {
            push_dir(true, d, &cull.solid_from_cutout_runs[d]);
        }

        let mut cursor = 0u32;
        self.batch_init.reserve(self.batches.len() * 2);
        self.batch_params.reserve(self.batches.len());
        for (bi, b) in self.batches.iter_mut().enumerate() {
            b.base = cursor;
            self.batch_init.push(cursor);
            self.batch_init.push(0);
            self.batch_params.push(BatchParamsPadded {
                run_start: b.run_start,
                run_end: b.run_end,
                batch_id: bi as u32,
                batch_base: cursor,
                total_quads: b.max_quads,
                _pad: [0; 59],
            });
            cursor += b.max_quads;
        }
        self.total_quads = cursor;
    }
}

struct SizeTargets {
    size: [u32; 2],
    used_w0: u32,
    used_h0: u32,
    pot_w0: u32,
    pot_h0: u32,
    num_mips: u32,
    depth_view: wgpu::TextureView,
    hiz_full_view: wgpu::TextureView,
    mip0_group: wgpu::BindGroup,
    ds4_groups: Vec<(wgpu::BindGroup, u32, u32)>,
    downsample_groups: Vec<(wgpu::BindGroup, u32, u32)>,
}

pub const HIZ_RING: usize = 3;

struct CachedGroups {
    bg_cull: [wgpu::BindGroup; HIZ_RING],
    bg_indirect: [wgpu::BindGroup; HIZ_RING],
    // Indexed by `[uniform_slot][quad_ids_slot]` so Pass 1 can pair the new
    // frame's uniforms with the previous frame's surviving quad IDs, and Pass 4
    // pairs the new frame's uniforms with its own surviving quad IDs.
    bg_scene_indirect: [[wgpu::BindGroup; HIZ_RING]; HIZ_RING],
}

pub struct HizCuller {
    depth_direct: wgpu::RenderPipeline,
    depth_indirect: wgpu::RenderPipeline,
    pub unit_solid_day_indirect: wgpu::RenderPipeline,
    pub unit_solid_night_indirect: wgpu::RenderPipeline,
    mip0_layout: wgpu::BindGroupLayout,
    ds4_layout: wgpu::BindGroupLayout,
    downsample_layout: wgpu::BindGroupLayout,
    cull_layout: wgpu::BindGroupLayout,
    indirect_layout: wgpu::BindGroupLayout,
    scene_indirect_layout: wgpu::BindGroupLayout,
    mip0_pipe: wgpu::ComputePipeline,
    ds4_pipe: wgpu::ComputePipeline,
    downsample_pipe: wgpu::ComputePipeline,
    cull_pipe: wgpu::ComputePipeline,
    indirect_pipe: wgpu::ComputePipeline,
    targets: Option<SizeTargets>,
    cull_u_buf: [wgpu::Buffer; HIZ_RING],
    batch_params_buf: [wgpu::Buffer; HIZ_RING],
    runs_buf: [wgpu::Buffer; HIZ_RING],
    batch_state_buf: [wgpu::Buffer; HIZ_RING],
    indirect_bufs: [wgpu::Buffer; HIZ_RING],
    quad_ids_bufs: [wgpu::Buffer; HIZ_RING],
    cached: Option<CachedGroups>,
    ping: usize,
    prev_valid: bool,
    prev_batches: Vec<BatchDesc>,
    last_scene_key: (u64, u64),
}

fn make_buf(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(256).div_ceil(16) * 16,
        usage,
        mapped_at_creation: false,
    })
}

fn storage_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    read_only: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    dynamic: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    }
}

impl HizCuller {
    pub fn new(
        gpu: &Gpu,
        renderer: &Renderer,
        live_module: &wgpu::ShaderModule,
        lightmaps_layout: &wgpu::BindGroupLayout,
        samples: u32,
    ) -> HizCuller {
        let device = &gpu.device;
        let hiz_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hiz"),
            source: wgpu::ShaderSource::Wgsl(include_str!("hiz.wgsl").into()),
        });

        let scene_indirect_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("scene indirect"),
                entries: &[
                    uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false),
                    storage_entry(2, wgpu::ShaderStages::VERTEX, true),
                ],
            });

        let make_depth = |label: &str, g0: &wgpu::BindGroupLayout, vs: &str| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[
                    Some(g0),
                    Some(&renderer.unit_atlas_layout),
                    Some(&renderer.unit_quads_layout),
                ],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: live_module,
                    entry_point: Some(vs),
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
                multisample: wgpu::MultisampleState {
                    count: 1,
                    ..Default::default()
                },
                fragment: None,
                multiview_mask: None,
                cache: None,
            })
        };
        let depth_direct = make_depth("hiz depth direct", &renderer.scene_layout, "vs_unit_depth_direct");
        let depth_indirect = make_depth("hiz depth indirect", &scene_indirect_layout, "vs_unit_depth_indirect");

        let make_indirect_unit = |label: &str, vs: &str, night: bool| {
            let layouts: Vec<Option<&wgpu::BindGroupLayout>> = if night {
                vec![
                    Some(&scene_indirect_layout),
                    Some(&renderer.unit_atlas_layout),
                    Some(&renderer.unit_quads_layout),
                    Some(lightmaps_layout),
                ]
            } else {
                vec![
                    Some(&scene_indirect_layout),
                    Some(&renderer.unit_atlas_layout),
                    Some(&renderer.unit_quads_layout),
                ]
            };
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: live_module,
                    entry_point: Some(vs),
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
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: live_module,
                    entry_point: Some(if night { "fs_solid" } else { "fs_solid_day" }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let unit_solid_day_indirect =
            make_indirect_unit("unit solid day indirect", "vs_unit_quad_indirect", false);
        let unit_solid_night_indirect = make_indirect_unit(
            "unit solid night indirect",
            "vs_unit_quad_night_indirect",
            true,
        );

        let cs = wgpu::ShaderStages::COMPUTE;
        let storage_tex = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: cs,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::R32Float,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let mip0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hiz mip0_4"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: cs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage_tex(1),
                uniform_entry(2, cs, false),
                storage_tex(10),
                storage_tex(11),
                storage_tex(14),
            ],
        });
        let ds4_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hiz ds_4"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: cs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage_tex(1),
                uniform_entry(2, cs, false),
                storage_tex(10),
                storage_tex(11),
                storage_tex(14),
            ],
        });
        let downsample_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hiz downsample"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: cs,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    storage_tex(1),
                    uniform_entry(2, cs, false),
                ],
            });
        let cull_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hiz cull quads"),
            entries: &[
                uniform_entry(4, cs, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: cs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                uniform_entry(6, cs, true),
                storage_entry(7, cs, true),
                storage_entry(8, cs, false),
                storage_entry(9, cs, false),
            ],
        });
        let indirect_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hiz indirect"),
            entries: &[
                uniform_entry(4, cs, false),
                storage_entry(12, cs, true),
                storage_entry(13, cs, false),
            ],
        });

        let make_cs = |label: &str, layouts: &[Option<&wgpu::BindGroupLayout>], entry: &str| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                module: &hiz_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let mip0_pipe = make_cs("cs_hiz_mip0_4", &[Some(&mip0_layout)], "cs_hiz_mip0_4");
        let ds4_pipe = make_cs("cs_hiz_ds_4", &[Some(&ds4_layout)], "cs_hiz_ds_4");
        let downsample_pipe = make_cs(
            "cs_hiz_downsample",
            &[Some(&downsample_layout)],
            "cs_hiz_downsample",
        );
        let cull_pipe = make_cs(
            "cs_cull_unit_quads",
            &[Some(&cull_layout), Some(&renderer.unit_quads_layout)],
            "cs_cull_unit_quads",
        );
        let indirect_pipe = make_cs(
            "cs_build_indirect",
            &[Some(&indirect_layout)],
            "cs_build_indirect",
        );

        let storage_dst = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let cull_u_buf = std::array::from_fn(|_| {
            make_buf(
                device,
                "hiz cull uniforms",
                std::mem::size_of::<CullUniforms>() as u64,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            )
        });
        let batch_params_buf = std::array::from_fn(|_| {
            make_buf(
                device,
                "hiz batch params",
                64 * BATCH_PARAM_STRIDE,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            )
        });
        let runs_buf = std::array::from_fn(|_| make_buf(device, "hiz runs", 1024 * 16, storage_dst));
        let batch_state_buf = std::array::from_fn(|_| {
            make_buf(
                device,
                "hiz batch state",
                64 * 8,
                storage_dst | wgpu::BufferUsages::COPY_SRC,
            )
        });
        let indirect_bufs = std::array::from_fn(|_| {
            make_buf(
                device,
                "hiz indirect",
                64 * SLOTS_PER_BATCH as u64 * 20,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
            )
        });
        let quad_ids_bufs = std::array::from_fn(|_| {
            make_buf(device, "hiz quad ids", 65_536 * 4, wgpu::BufferUsages::STORAGE)
        });

        HizCuller {
            depth_direct,
            depth_indirect,
            unit_solid_day_indirect,
            unit_solid_night_indirect,
            mip0_layout,
            ds4_layout,
            downsample_layout,
            cull_layout,
            indirect_layout,
            scene_indirect_layout,
            mip0_pipe,
            ds4_pipe,
            downsample_pipe,
            cull_pipe,
            indirect_pipe,
            targets: None,
            cull_u_buf,
            batch_params_buf,
            runs_buf,
            batch_state_buf,
            indirect_bufs,
            quad_ids_bufs,
            cached: None,
            ping: 0,
            prev_valid: false,
            prev_batches: Vec::new(),
            last_scene_key: (u64::MAX, u64::MAX),
        }
    }

    pub fn invalidate(&mut self) {
        self.prev_valid = false;
    }

    pub fn held_bytes(&self) -> u64 {
        let target_bytes = match &self.targets {
            Some(t) => {
                let depth = t.size[0] as u64 * t.size[1] as u64 * 4;
                let hiz = (t.pot_w0 as u64 * t.pot_h0 as u64 * 4) * 4 / 3;
                depth + hiz
            }
            None => 0,
        };
        let sum = |arr: &[wgpu::Buffer; HIZ_RING]| arr.iter().map(wgpu::Buffer::size).sum::<u64>();
        target_bytes
            + sum(&self.cull_u_buf)
            + sum(&self.batch_params_buf)
            + sum(&self.runs_buf)
            + sum(&self.batch_state_buf)
            + sum(&self.indirect_bufs)
            + sum(&self.quad_ids_bufs)
    }

    fn ensure_size(&mut self, gpu: &Gpu, size: [u32; 2]) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let device = &gpu.device;
        let [w, h] = size;
        let used_w0 = w.div_ceil(2).max(1);
        let used_h0 = h.div_ceil(2).max(1);
        let pot_w0 = used_w0.next_power_of_two().max(8);
        let pot_h0 = used_h0.next_power_of_two().max(8);
        let num_mips = (pot_w0.max(pot_h0).ilog2() + 1).max(4);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hiz depth"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());

        let hiz_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hiz pyramid"),
            size: wgpu::Extent3d {
                width: pot_w0,
                height: pot_h0,
                depth_or_array_layers: 1,
            },
            mip_level_count: num_mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let hiz_full_view = hiz_tex.create_view(&Default::default());
        let mip_views: Vec<wgpu::TextureView> = (0..num_mips)
            .map(|m| {
                hiz_tex.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: m,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();

        let make_mip_params = |p: MipParams| {
            let b = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hiz mip params"),
                size: std::mem::size_of::<MipParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM,
                mapped_at_creation: true,
            });
            b.slice(..)
                .get_mapped_range_mut()
                .expect("mapped")
                .copy_from_slice(bytemuck::bytes_of(&p));
            b.unmap();
            b
        };
        let p0 = make_mip_params(MipParams {
            src_w: w,
            src_h: h,
            dst_w: pot_w0,
            dst_h: pot_h0,
        });
        let mip0_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hiz mip0_4 bg"),
            layout: &self.mip0_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&mip_views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: p0.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::TextureView(&mip_views[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: wgpu::BindingResource::TextureView(&mip_views[2]),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: wgpu::BindingResource::TextureView(&mip_views[3]),
                },
            ],
        });

        let mut ds4_groups = Vec::new();
        let mut downsample_groups = Vec::new();
        let (mut sw, mut sh) = (pot_w0 / 8, pot_h0 / 8);
        let mut m = 4usize;
        while m + 4 <= num_mips as usize && sw >= 16 && sh >= 16 {
            let dw = sw / 2;
            let dh = sh / 2;
            let pm = make_mip_params(MipParams {
                src_w: sw,
                src_h: sh,
                dst_w: dw,
                dst_h: dh,
            });
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("hiz ds4 bg"),
                layout: &self.ds4_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m - 1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: pm.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m + 1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m + 2]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m + 3]),
                    },
                ],
            });
            ds4_groups.push((bg, dw, dh));
            sw /= 16;
            sh /= 16;
            m += 4;
        }
        while m < num_mips as usize {
            let dw = (sw / 2).max(1);
            let dh = (sh / 2).max(1);
            let pm = make_mip_params(MipParams {
                src_w: sw,
                src_h: sh,
                dst_w: dw,
                dst_h: dh,
            });
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("hiz ds bg"),
                layout: &self.downsample_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m - 1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&mip_views[m]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: pm.as_entire_binding(),
                    },
                ],
            });
            downsample_groups.push((bg, dw, dh));
            sw = dw;
            sh = dh;
            m += 1;
        }

        self.targets = Some(SizeTargets {
            size,
            used_w0,
            used_h0,
            pot_w0,
            pot_h0,
            num_mips,
            depth_view,
            hiz_full_view,
            mip0_group,
            ds4_groups,
            downsample_groups,
        });
        self.cached = None;
    }

    fn ensure_buffers(&mut self, gpu: &Gpu, inputs: &HizInputs, cur: usize) {
        let device = &gpu.device;
        let storage_dst = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let mut grew = false;

        let need_runs = (inputs.runs.len().max(1) * 16) as u64;
        if self.runs_buf[cur].size() < need_runs {
            let cap = (need_runs + need_runs / 2).max(1024 * 16);
            self.runs_buf[cur] = make_buf(device, "hiz runs", cap, storage_dst);
            grew = true;
        }
        let nb = inputs.batches.len().max(1) as u64;
        let need_params = nb * BATCH_PARAM_STRIDE;
        if self.batch_params_buf[cur].size() < need_params {
            let cap_b = (nb + nb / 2).max(64);
            self.batch_params_buf[cur] = make_buf(
                device,
                "hiz batch params",
                cap_b * BATCH_PARAM_STRIDE,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            );
            self.batch_state_buf[cur] = make_buf(
                device,
                "hiz batch state",
                cap_b * 8,
                storage_dst | wgpu::BufferUsages::COPY_SRC,
            );
            grew = true;
        }
        let need_ind = nb * SLOTS_PER_BATCH as u64 * 20;
        if self.indirect_bufs[cur].size() < need_ind {
            let cap_b = (nb + nb / 2).max(64);
            self.indirect_bufs[cur] = make_buf(
                device,
                "hiz indirect",
                cap_b * SLOTS_PER_BATCH as u64 * 20,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
            );
            grew = true;
        }
        let need_quads = (inputs.total_quads.max(1) as u64) * 4;
        if self.quad_ids_bufs[cur].size() < need_quads {
            let cap = (need_quads + need_quads / 2).max(65_536 * 4);
            self.quad_ids_bufs[cur] =
                make_buf(device, "hiz quad ids", cap, wgpu::BufferUsages::STORAGE);
            grew = true;
        }
        if grew {
            self.cached = None;
        }
    }

    fn ensure_groups(&mut self, gpu: &Gpu, uniforms_bufs: &[wgpu::Buffer; HIZ_RING]) {
        if self.cached.is_some() {
            return;
        }
        let device = &gpu.device;
        let t = self.targets.as_ref().expect("hiz targets");
        let bg_cull = std::array::from_fn(|p| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("hiz cull bg"),
                layout: &self.cull_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.cull_u_buf[p].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&t.hiz_full_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.batch_params_buf[p],
                            offset: 0,
                            size: wgpu::BufferSize::new(32),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: self.runs_buf[p].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: self.batch_state_buf[p].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: self.quad_ids_bufs[p].as_entire_binding(),
                    },
                ],
            })
        });
        let bg_indirect = std::array::from_fn(|p| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("hiz indirect bg"),
                layout: &self.indirect_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.cull_u_buf[p].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 12,
                        resource: self.batch_state_buf[p].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 13,
                        resource: self.indirect_bufs[p].as_entire_binding(),
                    },
                ],
            })
        });
        let bg_scene_indirect = std::array::from_fn(|u_slot| {
            std::array::from_fn(|q_slot| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("scene indirect bg"),
                    layout: &self.scene_indirect_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uniforms_bufs[u_slot].as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.quad_ids_bufs[q_slot].as_entire_binding(),
                        },
                    ],
                })
            })
        });
        self.cached = Some(CachedGroups {
            bg_cull,
            bg_indirect,
            bg_scene_indirect,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_cull(
        &mut self,
        gpu: &Gpu,
        renderer: &Renderer,
        encoder: &mut wgpu::CommandEncoder,
        uniforms_bufs: &[wgpu::Buffer; HIZ_RING],
        scene_group: &wgpu::BindGroup,
        frame_slot: usize,
        size: [u32; 2],
        vp: &crate::camera::Mat4,
        eye_ortho: [f32; 4],
        solid: [&UnitBatches; 6],
        cutout: [&UnitBatches; 6],
        sections_buf: &wgpu::Buffer,
        sections_version: u64,
        inputs: &HizInputs,
    ) {
        if inputs.total_quads == 0 || inputs.batches.is_empty() {
            return;
        }
        if self.last_scene_key != inputs.scene_key {
            self.prev_valid = false;
            self.last_scene_key = inputs.scene_key;
        }
        let cur = frame_slot % HIZ_RING;
        let prev = self.ping;
        if cur == prev {
            self.prev_valid = false;
        }

        self.ensure_size(gpu, size);
        self.ensure_buffers(gpu, inputs, cur);
        self.ensure_groups(gpu, uniforms_bufs);

        let t = self.targets.as_ref().unwrap();
        let cull_u = CullUniforms {
            vp: to_f32(vp),
            eye_ortho,
            dims: [size[0], size[1], t.used_w0, t.used_h0],
            counts: [t.num_mips - 1, inputs.batches.len() as u32, 0, 0],
        };
        gpu.queue
            .write_buffer(&self.cull_u_buf[cur], 0, bytemuck::bytes_of(&cull_u));
        gpu.queue
            .write_buffer(&self.runs_buf[cur], 0, bytemuck::cast_slice(&inputs.runs));
        gpu.queue.write_buffer(
            &self.batch_params_buf[cur],
            0,
            bytemuck::cast_slice(&inputs.batch_params),
        );
        gpu.queue.write_buffer(
            &self.batch_state_buf[cur],
            0,
            bytemuck::cast_slice(&inputs.batch_init),
        );

        let g = self.cached.as_ref().unwrap();
        let unit_atlas = renderer
            .block_atlas
            .unit_group
            .as_ref()
            .expect("block atlas has unit table");

        // Pass 1: 1x Depth-only occluder prepass.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hiz depth prepass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_viewport(0.0, 0.0, size[0] as f32, size[1] as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, size[0], size[1]);
            pass.set_index_buffer(renderer.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(1, unit_atlas, &[]);
            if self.prev_valid && !self.prev_batches.is_empty() {
                pass.set_pipeline(&self.depth_indirect);
                pass.set_bind_group(0, &g.bg_scene_indirect[cur][prev], &[]);
                let mut bound: Option<(bool, usize, usize)> = None;
                for (bi, b) in self.prev_batches.iter().enumerate() {
                    let key = (b.is_sfc, b.dir, b.buf);
                    if bound != Some(key) {
                        let ub = if b.is_sfc {
                            cutout[b.dir]
                        } else {
                            solid[b.dir]
                        };
                        renderer.bind_unit_buffer(
                            &mut pass,
                            ub,
                            b.buf,
                            sections_buf,
                            sections_version,
                        );
                        bound = Some(key);
                    }
                    let slots = b
                        .max_quads
                        .div_ceil(crate::gpu::INDEX_CHUNK_QUADS)
                        .min(SLOTS_PER_BATCH);
                    let base_slot = bi as u64 * SLOTS_PER_BATCH as u64;
                    for k in 0..slots as u64 {
                        pass.draw_indexed_indirect(&self.indirect_bufs[prev], (base_slot + k) * 20);
                    }
                }
            } else {
                pass.set_pipeline(&self.depth_direct);
                pass.set_bind_group(0, scene_group, &[]);
                let mut bound: Option<(bool, usize, usize)> = None;
                for b in &inputs.batches {
                    let key = (b.is_sfc, b.dir, b.buf);
                    if bound != Some(key) {
                        let ub = if b.is_sfc {
                            cutout[b.dir]
                        } else {
                            solid[b.dir]
                        };
                        renderer.bind_unit_buffer(
                            &mut pass,
                            ub,
                            b.buf,
                            sections_buf,
                            sections_version,
                        );
                        bound = Some(key);
                    }
                    for r in &inputs.runs[b.run_start as usize..b.run_end as usize] {
                        let count = r[2] - r[1];
                        if count > 0 {
                            draw_indexed_quads(&mut pass, r[0], count, 0);
                        }
                    }
                }
            }
        }

        // Pass 2 + Pass 3: Hi-Z mip pyramid + per-quad conservative cull + indirect args.
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hiz pyramid"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.mip0_pipe);
            cpass.set_bind_group(0, &t.mip0_group, &[]);
            cpass.dispatch_workgroups(t.pot_w0 / 8, t.pot_h0 / 8, 1);

            if !t.ds4_groups.is_empty() {
                cpass.set_pipeline(&self.ds4_pipe);
                for (bg, dw, dh) in &t.ds4_groups {
                    cpass.set_bind_group(0, bg, &[]);
                    cpass.dispatch_workgroups(dw / 8, dh / 8, 1);
                }
            }

            if !t.downsample_groups.is_empty() {
                cpass.set_pipeline(&self.downsample_pipe);
                for (bg, dw, dh) in &t.downsample_groups {
                    cpass.set_bind_group(0, bg, &[]);
                    cpass.dispatch_workgroups(dw.div_ceil(8), dh.div_ceil(8), 1);
                }
            }
        }
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hiz cull"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.cull_pipe);
            let mut bound: Option<(bool, usize, usize)> = None;
            for (bi, b) in inputs.batches.iter().enumerate() {
                if b.max_quads == 0 {
                    continue;
                }
                let dyn_off = (bi as u64 * BATCH_PARAM_STRIDE) as u32;
                cpass.set_bind_group(0, &g.bg_cull[cur], &[dyn_off]);
                let key = (b.is_sfc, b.dir, b.buf);
                if bound != Some(key) {
                    let ub = if b.is_sfc {
                        cutout[b.dir]
                    } else {
                        solid[b.dir]
                    };
                    renderer.bind_unit_buffer_compute(
                        &mut cpass,
                        1,
                        ub,
                        b.buf,
                        sections_buf,
                        sections_version,
                    );
                    bound = Some(key);
                }
                cpass.dispatch_workgroups(b.max_quads.div_ceil(256), 1, 1);
            }

            cpass.set_pipeline(&self.indirect_pipe);
            cpass.set_bind_group(0, &g.bg_indirect[cur], &[]);
            cpass.dispatch_workgroups((inputs.batches.len() as u32).div_ceil(64), 1, 1);
        }

        self.ping = cur;
        self.prev_batches.clear();
        self.prev_batches.extend_from_slice(&inputs.batches);
        self.prev_valid = true;
    }

    // Pass 4: Draws all Hi-Z-visible solid & sfc batches via `draw_indexed_indirect`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_indirect(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        renderer: &Renderer,
        night: bool,
        lightmaps: &wgpu::BindGroup,
        solid: [&UnitBatches; 6],
        cutout: [&UnitBatches; 6],
        sections_buf: &wgpu::Buffer,
        sections_version: u64,
        inputs: &HizInputs,
    ) {
        if inputs.total_quads == 0 || inputs.batches.is_empty() {
            return;
        }
        let cur = self.ping;
        let g = self.cached.as_ref().expect("record_cull ran before draw");
        let unit_atlas = renderer
            .block_atlas
            .unit_group
            .as_ref()
            .expect("block atlas has unit table");
        pass.set_bind_group(0, &g.bg_scene_indirect[cur][cur], &[]);
        pass.set_bind_group(1, unit_atlas, &[]);
        if night {
            pass.set_bind_group(3, lightmaps, &[]);
        }
        pass.set_pipeline(if night {
            &self.unit_solid_night_indirect
        } else {
            &self.unit_solid_day_indirect
        });
        let mut bound: Option<(bool, usize, usize)> = None;
        for (bi, b) in inputs.batches.iter().enumerate() {
            let key = (b.is_sfc, b.dir, b.buf);
            if bound != Some(key) {
                let ub = if b.is_sfc {
                    cutout[b.dir]
                } else {
                    solid[b.dir]
                };
                renderer.bind_unit_buffer(pass, ub, b.buf, sections_buf, sections_version);
                bound = Some(key);
            }
            let slots = b
                .max_quads
                .div_ceil(crate::gpu::INDEX_CHUNK_QUADS)
                .min(SLOTS_PER_BATCH);
            let base_slot = bi as u64 * SLOTS_PER_BATCH as u64;
            for k in 0..slots as u64 {
                pass.draw_indexed_indirect(&self.indirect_bufs[cur], (base_slot + k) * 20);
            }
        }
    }
}

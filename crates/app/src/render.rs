//! The 3D viewport's GPU side, the way Aether does it (its gpu.rs, "Option
//! B"): egui's pass has no depth buffer, so the scene renders in a pass of
//! our own into an offscreen MSAA target with depth, resolved into a texture
//! egui shows as an image. The encoder is submitted inside `App::ui`, before
//! egui's own frame, so the picture is never a frame late.
//!
//! Skinned vertices change every frame, so vertex buffers are rewritten per
//! draw; index buffers, textures and material bind groups are cached by the
//! caller's mesh id.

use aether_core::mesh::BlendMode;
use aether_render::display::{Display, Input};
use aether_render::render::{
    gpu::{self, MeshLayouts, DEPTH_FORMAT, HDR_FORMAT, MSAA_SAMPLES as MSAA},
    scene,
};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use std::collections::HashMap;

const _: () = assert!(std::mem::size_of::<MeshVertex>() == 84);

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// Rows of the blended rotation, for poses with model-space normal maps.
    pub rotation: [f32; 9],
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct LineVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

/// A vertex of a transparent effect batch (particles, effect meshes, trails).
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct FxVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// 1 = additive, 0 = alpha blend.
    pub additive: f32,
    /// Greyscale bits: 1 colour from the palette, 2 alpha from the palette.
    pub mode: f32,
    /// (base colour scale, colour ramp row factor, alpha ramp factor).
    pub grey: [f32; 3],
}

pub struct FxBatch {
    pub verts: Vec<FxVertex>,
    pub indices: Vec<u32>,
    /// Game-relative texture; empty = white.
    pub texture: String,
    /// Greyscale palette texture (empty = none).
    pub palette: String,
}

pub struct DrawMesh<'a> {
    pub surface: &'a aether_core::preview::Material,
    pub id: u64,
    pub vertices: &'a [MeshVertex],
    pub indices: &'a [u16],
    pub texture: &'a str,
    pub alpha_test: f32,
    pub tint: [f32; 4],
    /// Use a solid tint while preserving alpha-tested silhouettes.
    pub clay: bool,
    /// Draw back faces too (skin: hides head/body seams).
    pub double_sided: bool,
    /// Alpha-blended over what is already drawn (texture alpha), after the
    /// opaque meshes, without depth writes: face scars and marks.
    pub blend: bool,
}

/// An effect shader (EFSH membrane) over a mesh of this frame.
pub struct Shell<'a> {
    pub mesh: u64,
    /// Empty: no fill layer.
    pub fill_texture: &'a str,
    /// Empty: no palette lookup.
    pub palette: &'a str,
    /// rgb and alpha of the fill layer.
    pub fill: [f32; 4],
    pub edge: [f32; 4],
    pub uv_scale: [f32; 2],
    pub uv_offset: [f32; 2],
    pub eye: [f32; 3],
    pub falloff: f32,
}

pub struct Frame<'a> {
    pub room: Option<&'a crate::scene::RoomLighting>,
    pub vfs: Option<&'a sds_vfs::Vfs>,
    pub view_proj: [f32; 16],
    pub light: [f32; 3],
    pub eye: [f32; 3],
    pub focus_distance: f32,
    pub studio: aether_core::preview::Studio,
    pub meshes: Vec<DrawMesh<'a>>,
    /// Depth-tested lines (grid, path).
    pub lines: Vec<LineVertex>,
    /// Lines drawn over everything (skeleton, markers).
    pub overlay: Vec<LineVertex>,
    /// Transparent effects, after the opaque meshes.
    pub fx: Vec<FxBatch>,
    /// Effect shaders on the meshes, between the meshes and the effects.
    pub shells: Vec<Shell<'a>>,
    pub clear: [f64; 3],
    /// Alpha of the cleared background: 1 in the viewport, 0 for exports
    /// (the actor on a transparent background).
    pub clear_alpha: f64,
    /// Extra ambient light (0 in the viewport; brighter for previews).
    pub ambient: f32,
}

fn bytes<T>(v: &[T]) -> &[u8] {
    // SAFETY: only used with the repr(C) all-f32 vertex structs above and
    // u16 indices: no padding, no invalid bit patterns, read-only borrow.
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

fn camera_data(frame: &Frame<'_>) -> ([f32; scene::CAMERA_UNIFORM_SIZE / 4], [f32; 28]) {
    use aether_core::preview::{ambient_matrix, NEUTRAL_CUBE, NEUTRAL_KEY};
    let basis = |row: usize| {
        let v: [f32; 3] = std::array::from_fn(|i| frame.view_proj[4 * i + row]);
        let length = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
        v.map(|x| x / length)
    };
    let mut lighting = frame.room.map(|room| room.ambient).unwrap_or_else(|| {
        let mut values = [0.; 20];
        for (dst, row) in values[..12]
            .chunks_exact_mut(4)
            .zip(ambient_matrix(&NEUTRAL_CUBE))
        {
            dst.copy_from_slice(&row);
        }
        values[12..15].copy_from_slice(&frame.light);
        values[16..19].copy_from_slice(&NEUTRAL_KEY);
        values
    });
    for x in &mut lighting[..12] {
        *x *= frame.studio.fill;
    }
    for i in [3, 7, 11] {
        lighting[i] += frame.ambient;
    }
    for x in &mut lighting[16..19] {
        *x *= frame.studio.key;
    }
    scene::SceneCamera {
        view_proj: frame.view_proj,
        right: basis(0),
        up: basis(1),
        eye: frame.eye,
        focus_distance: frame.focus_distance,
        clock: 0.,
        lighting,
        optics: frame.room.map(|r| r.optics).unwrap_or([0.; 24]),
    }
    .pack(&frame.studio)
}

fn uniform(m: &DrawMesh<'_>, probe: aether_core::preview::Mask, normal: bool) -> Vec<u8> {
    let mut lit = m.surface.lighting.clone();
    if !normal {
        lit.msn = false;
    }
    // RaceMenu skin and face layers have already been composited by the VFS loader.
    if m.texture.contains('#') {
        lit.skin_tint = false;
        lit.facegen = false;
    }
    if m.clay {
        lit = Default::default();
    }
    let blend = if m.surface.additive {
        BlendMode::Additive
    } else if m.blend {
        BlendMode::Alpha
    } else {
        BlendMode::Opaque
    };
    let mut data = gpu::material_uniform_bytes(
        &m.surface.details,
        &lit,
        m.tint,
        (m.alpha_test > 0.).then_some(m.alpha_test),
        m.surface.effect,
        blend,
    );
    let tail = data.len() - 4;
    if !m.clay {
        data[tail..].copy_from_slice(&(probe as u8 as f32).to_le_bytes());
    }
    data
}

struct Target {
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolve: wgpu::TextureView,
    hdr: wgpu::TextureView,
    input: Input,
    linear: wgpu::TextureView,
    pre_depth: wgpu::TextureView,
    camera: wgpu::BindGroup,
    resolve_tex: wgpu::Texture,
    size: (u32, u32),
    egui_id: egui::TextureId,
}

struct MeshCache {
    vbuf: wgpu::Buffer,
    vcap: usize,
    ibuf: wgpu::Buffer,
    icount: u32,
    bind: wgpu::BindGroup,
    material: wgpu::BindGroup,
    params: wgpu::Buffer,
    aux: wgpu::BindGroup,
}

struct Texture {
    mask: aether_core::preview::Mask,
    view: wgpu::TextureView,
    fallback: bool,
}

pub struct Gpu {
    rs: RenderState,
    mesh_pipeline: wgpu::RenderPipeline,
    mesh_pipeline_2s: wgpu::RenderPipeline,
    mesh_pipeline_blend: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    camera_buf: wgpu::Buffer,
    camera_bind: wgpu::BindGroup,
    layouts: MeshLayouts,
    display: Display,
    prepass: [wgpu::RenderPipeline; 2],
    camera_pre: wgpu::BindGroup,
    shadows: aether_render::render::shadow::ShadowMaps,
    lights: wgpu::Buffer,
    cubes: HashMap<String, gpu::GpuCube>,
    sampler: wgpu::Sampler,
    textures: HashMap<String, Texture>,
    meshes: HashMap<u64, MeshCache>,
    lines_buf: Option<(wgpu::Buffer, usize)>,
    fx_pipeline: wgpu::RenderPipeline,
    fx_layout: wgpu::BindGroupLayout,
    shell_pipeline: wgpu::RenderPipeline,
    shell_layout: wgpu::BindGroupLayout,
    fx_binds: HashMap<String, wgpu::BindGroup>,
    clamp_sampler: wgpu::Sampler,
    fx_vbuf: Option<(wgpu::Buffer, usize)>,
    fx_ibuf: Option<(wgpu::Buffer, usize)>,
    overlay_buf: Option<(wgpu::Buffer, usize)>,
    target: Option<Target>,
    /// Offscreen target of `capture` (exports), kept apart from the viewport's.
    capture_target: Option<Target>,
}

impl Gpu {
    pub fn new(rs: RenderState) -> Gpu {
        let device = &rs.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Studio viewport"),
            source: wgpu::ShaderSource::Wgsl(
                aether_render::display::effect_shader(include_str!("render.wgsl")).into(),
            ),
        });
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sds-camera-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layouts = MeshLayouts::new(device);
        let display = Display::new(device);
        let lights = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sds-light-buffer"),
            size: scene::LIGHTS_UNIFORM_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sds-camera"),
            size: scene::CAMERA_UNIFORM_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sds-camera-bind"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buf.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sds-wrap"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });

        let dummy = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("sds-empty-depth"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let shadows = aether_render::render::shadow::ShadowMaps::new(
            device,
            &layouts.camera_layout,
            &lights,
            &dummy,
        );
        let camera_pre = shadows.bind(
            device,
            &layouts.camera_layout,
            &camera_buf,
            &lights,
            &dummy,
            true,
        );
        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sds-skinned-mesh"),
            bind_group_layouts: &[
                Some(&layouts.camera_layout),
                Some(&layouts.texture_layout),
                Some(&layouts.mesh_uniform_layout),
                Some(&layouts.mesh_aux_layout),
            ],
            immediate_size: 0,
        });
        let pre_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sds-skinned-depth"),
            bind_group_layouts: &[
                Some(&layouts.camera_layout),
                Some(&layouts.texture_layout),
                Some(&layouts.mesh_uniform_layout),
            ],
            immediate_size: 0,
        });
        let prepass = [false, true].map(|double| {
            gpu::depth_pipeline_for(device, &pre_layout, &layouts.shader, true, double)
        });
        let line_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sds-line-layout"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        let blend_target = [Some(wgpu::ColorTargetState {
            format: HDR_FORMAT,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let depth = |write: bool, compare: wgpu::CompareFunction| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            })
        };
        let mesh_pipe = |cull, blend| {
            gpu::mesh_pipeline_for(
                device,
                &mesh_layout,
                &layouts.shader,
                true,
                blend,
                cull,
                true,
            )
        };
        let mesh_pipeline = mesh_pipe(Some(wgpu::Face::Back), false);
        let mesh_pipeline_2s = mesh_pipe(None, false);
        let mesh_pipeline_blend = mesh_pipe(None, true);
        let line_pipe = |tested: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("sds-line"),
                layout: Some(&line_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_line"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<LineVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
                    }],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_line"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: if tested { HDR_FORMAT } else { COLOR_FORMAT },
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: if tested {
                    depth(false, wgpu::CompareFunction::LessEqual)
                } else {
                    None
                },
                multisample: wgpu::MultisampleState {
                    count: if tested { MSAA } else { 1 },
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let fx_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sds-fx-layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let fx_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sds-fx-pl"),
            bind_group_layouts: &[Some(&camera_layout), Some(&fx_layout)],
            immediate_size: 0,
        });
        let fx_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sds-fx"),
            layout: Some(&fx_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_fx"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<FxVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x4, 3 => Float32, 4 => Float32, 5 => Float32x3],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_fx"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &blend_target,
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: depth(false, wgpu::CompareFunction::LessEqual),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        let shell_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sds-shell"),
            source: wgpu::ShaderSource::Wgsl(
                aether_render::display::effect_shader(include_str!("shell.wgsl")).into(),
            ),
        });
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let shell_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sds-shell-layout"),
            entries: &[
                tex_entry(0),
                sampler_entry(1),
                tex_entry(2),
                sampler_entry(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let shell_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sds-shell-pl"),
            bind_group_layouts: &[Some(&camera_layout), Some(&shell_layout)],
            immediate_size: 0,
        });
        let shell_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sds-shell"),
            layout: Some(&shell_pl),
            vertex: wgpu::VertexState {
                module: &shell_shader,
                entry_point: Some("vs_shell"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x3, 5 => Float32x3, 6 => Float32x3],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shell_shader,
                entry_point: Some("fs_shell"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &blend_target,
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, front_face: wgpu::FrontFace::Ccw, cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: depth(false, wgpu::CompareFunction::LessEqual),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        let clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sds-clamp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let line_pipeline = line_pipe(true);
        let overlay_pipeline = line_pipe(false);
        Gpu {
            rs,
            mesh_pipeline,
            mesh_pipeline_2s,
            mesh_pipeline_blend,
            line_pipeline,
            overlay_pipeline,
            camera_buf,
            camera_bind,
            layouts,
            display,
            prepass,
            lights,
            camera_pre,
            shadows,
            cubes: HashMap::new(),
            sampler,
            textures: HashMap::new(),
            meshes: HashMap::new(),
            lines_buf: None,
            fx_pipeline,
            fx_layout,
            shell_pipeline,
            shell_layout,
            fx_binds: HashMap::new(),
            clamp_sampler,
            fx_vbuf: None,
            fx_ibuf: None,
            overlay_buf: None,
            target: None,
            capture_target: None,
        }
    }

    /// Invalidate cached views as well as indices. A texture can be
    /// overwritten on disk without changing the VFS key.
    pub fn reload_assets(&mut self) {
        self.clear_meshes();
        self.fx_binds.clear();
        self.textures.clear();
        self.cubes.clear();
    }

    /// Forget cached meshes (a new character was loaded).
    pub fn clear_meshes(&mut self) {
        self.meshes.clear();
    }

    fn texture(
        &mut self,
        path: &str,
        load: &mut dyn FnMut(&str) -> Option<aether_core::preview::Pixels>,
    ) -> &Texture {
        if !self.textures.contains_key(path) {
            let (levels, mask, fallback) = match (!path.is_empty() && path != "#flat")
                .then(|| load(path))
                .flatten()
            {
                Some(p) => {
                    let top = (p.image.width, p.image.height, p.image.rgba);
                    // Face and hair tints are applied to the top level, so
                    // these derived keys also need regenerated lower levels.
                    let levels = if path.contains('#') {
                        mip_chain(top.0, top.1, top.2)
                    } else {
                        std::iter::once(top).chain(p.lower).collect()
                    };
                    (levels, p.mask, false)
                }
                None => {
                    let rgba = if path == "#flat" {
                        vec![128, 128, 255, 0]
                    } else {
                        vec![255; 4]
                    };
                    (vec![(1, 1, rgba)], Default::default(), true)
                }
            };
            let (w, h) = (levels[0].0, levels[0].1);
            let device = &self.rs.device;
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("sds-diffuse"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: levels.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (level, (lw, lh, data)) in levels.iter().enumerate() {
                self.rs.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * lw),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width: *lw,
                        height: *lh,
                        depth_or_array_layers: 1,
                    },
                );
            }
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            self.textures.insert(
                path.to_string(),
                Texture {
                    view,
                    fallback,
                    mask,
                },
            );
        }
        &self.textures[path]
    }

    fn ensure_target(&mut self, size: (u32, u32), supersample: bool) {
        let extent = aether_render::display::render_extent(size, supersample, &self.rs.device);
        if self
            .target
            .as_ref()
            .is_some_and(|t| t.size == size && t.msaa.texture().width() == extent.width)
        {
            return;
        }
        let device = &self.rs.device;
        let base = wgpu::TextureDescriptor {
            label: Some("sds-viewport"),
            size: extent,
            mip_level_count: 1,
            sample_count: MSAA,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        };
        let msaa = device
            .create_texture(&base)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let depth = device
            .create_texture(&wgpu::TextureDescriptor {
                format: DEPTH_FORMAT,
                ..base
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let view = |format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    format,
                    sample_count: 1,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    ..base
                })
                .create_view(&Default::default())
        };
        let linear = view(wgpu::TextureFormat::R32Float);
        let pre_depth = view(DEPTH_FORMAT);
        let hdr = view(HDR_FORMAT);
        let input = self.display.input(device, &hdr);
        let camera = self.shadows.bind(
            device,
            &self.layouts.camera_layout,
            &self.camera_buf,
            &self.lights,
            &linear,
            false,
        );
        let resolve_tex = device.create_texture(&wgpu::TextureDescriptor {
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            format: COLOR_FORMAT,
            sample_count: 1,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            ..base
        });
        let resolve = resolve_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut renderer = self.rs.renderer.write();
        let egui_id = match self.target.take() {
            Some(old) => {
                renderer.update_egui_texture_from_wgpu_texture(
                    device,
                    &resolve,
                    wgpu::FilterMode::Linear,
                    old.egui_id,
                );
                old.egui_id
            }
            None => renderer.register_native_texture(device, &resolve, wgpu::FilterMode::Linear),
        };
        self.target = Some(Target {
            msaa,
            depth,
            hdr,
            linear,
            pre_depth,
            camera,
            input,
            resolve,
            resolve_tex,
            size,
            egui_id,
        });
    }

    fn line_buffer(device: &wgpu::Device, slot: &mut Option<(wgpu::Buffer, usize)>, n: usize) {
        if slot.as_ref().is_none_or(|(_, cap)| *cap < n) {
            let cap = n.next_power_of_two().max(1024);
            *slot = Some((
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("sds-lines"),
                    size: (cap * std::mem::size_of::<LineVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                cap,
            ));
        }
    }

    /// Render a frame; returns the texture to show.
    pub fn render(
        &mut self,
        size: (u32, u32),
        frame: &Frame,
        load_texture: &mut dyn FnMut(&str) -> Option<aether_core::preview::Pixels>,
    ) -> egui::TextureId {
        let size = (size.0.max(1), size.1.max(1));
        self.ensure_target(size, frame.studio.supersample);

        let (cam, optics) = camera_data(frame);
        let clear = if optics[19] > 0. {
            aether_core::illumination::light_color(frame.clear.map(|x| x as f32), 1.).map(f64::from)
        } else {
            frame.clear
        };
        self.rs.queue.write_buffer(&self.camera_buf, 0, bytes(&cam));
        let mut lights = frame.room.map(|r| r.lights.clone()).unwrap_or_default();
        for l in &mut lights {
            l.color = l.color.map(|x| x * frame.studio.key);
        }
        self.rs
            .queue
            .write_buffer(&self.lights, 0, &scene::lights_uniform(&lights));

        // Meshes: (re)upload vertices, cache indices and materials.
        for m in &frame.meshes {
            let device = self.rs.device.clone();
            let needs_new = self
                .meshes
                .get(&m.id)
                .is_none_or(|c| c.vcap < m.vertices.len());
            if needs_new {
                let l = &m.surface.lighting;
                let slot7 = if !l.backlight_texture.is_empty() {
                    &l.backlight_texture
                } else {
                    &l.specular_texture
                };
                let aux0 = if m.surface.effect {
                    &m.surface.details.greyscale_texture
                } else {
                    &l.normal_texture
                };
                let snow = l
                    .snow
                    .as_ref()
                    .map(|s| [s.diffuse.as_str(), s.normal.as_str(), s.detail.as_str()])
                    .unwrap_or([""; 3]);
                let base = if m.clay { "" } else { m.texture };
                for path in [
                    base,
                    "",
                    "#flat",
                    aux0,
                    &l.env_mask_texture,
                    &l.glow_texture,
                    slot7,
                    &l.height_texture,
                    &l.softrim_texture,
                    &l.inner_texture,
                    snow[0],
                    snow[1],
                    snow[2],
                ] {
                    self.texture(path, load_texture);
                }
                let normal_ok = !aux0.is_empty() && !self.textures[aux0].fallback;
                let probe = self.textures[&l.env_mask_texture].mask;
                if std::env::var_os("SDS_SHAPES").is_some() {
                    eprintln!(
                        "MATERIAL {} pbr={} mask={probe:?} normal={} slot5={}",
                        m.texture, l.pbr, normal_ok, l.env_mask_texture
                    );
                }
                let key = if l.env_scale > 0. {
                    l.env_texture.as_str()
                } else {
                    ""
                };
                let cube = self.cubes.entry(key.to_string()).or_insert_with(|| {
                    let decoded = frame.vfs.and_then(|vfs| {
                        if key.is_empty() {
                            return None;
                        }
                        let data = vfs
                            .read(key)
                            .or_else(|_| vfs.read(&format!("textures/{key}")))
                            .ok()?;
                        aether_core::texture::decode_cube_capped(&data, 512).ok()
                    });
                    if let Some(c) = decoded {
                        gpu::upload_cube(&device, &self.rs.queue, key, c.side, &c.faces)
                    } else {
                        gpu::upload_cube(
                            &device,
                            &self.rs.queue,
                            "fallback",
                            1,
                            &vec![vec![0, 0, 0, 255]; 6],
                        )
                    }
                });
                let tex = |name: &str| &self.textures[name].view;
                let normal = if normal_ok || m.surface.effect {
                    aux0.as_str()
                } else {
                    "#flat"
                };
                let aux = gpu::aux_bind_group(
                    &device,
                    &self.layouts.mesh_aux_layout,
                    &self.sampler,
                    &self.clamp_sampler,
                    tex(normal),
                    tex(&l.glow_texture),
                    tex(&l.env_mask_texture),
                    &cube.view,
                    tex(&l.height_texture),
                    tex(&l.softrim_texture),
                    tex(slot7),
                    tex(&l.inner_texture),
                    tex(""),
                    snow.map(tex),
                );
                let mut indices = m.indices.to_vec();
                if indices.len() % 2 == 1 {
                    indices.push(0);
                }
                let ibuf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("sds-index"),
                    size: (indices.len() * 2).max(4) as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.rs.queue.write_buffer(&ibuf, 0, bytes(&indices));
                let vcap = m.vertices.len().max(1);
                let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("sds-vertex"),
                    size: (vcap * std::mem::size_of::<MeshVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let data = uniform(m, probe, normal_ok);
                let params = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("sds-mesh-material"),
                    size: data.len() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.rs.queue.write_buffer(&params, 0, &data);
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("sds-mesh-texture"),
                    layout: &self.layouts.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(tex(base)),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });
                let material = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("sds-material"),
                    layout: &self.layouts.mesh_uniform_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params.as_entire_binding(),
                    }],
                });
                self.meshes.insert(
                    m.id,
                    MeshCache {
                        vbuf,
                        vcap,
                        ibuf,
                        icount: m.indices.len() as u32,
                        bind,
                        params,
                        material,
                        aux,
                    },
                );
            } else if m.surface.effect {
                self.rs.queue.write_buffer(
                    &self.meshes[&m.id].params,
                    0,
                    &uniform(m, Default::default(), false),
                );
            }
            let c = &self.meshes[&m.id];
            self.rs.queue.write_buffer(&c.vbuf, 0, bytes(m.vertices));
        }

        // Effect shaders: a uniform and a bind group per shell, per frame.
        let mut shells: Vec<(u64, wgpu::BindGroup)> = Vec::new();
        for s in &frame.shells {
            if !self.meshes.contains_key(&s.mesh) {
                continue;
            }
            let has_fill =
                !s.fill_texture.is_empty() && !self.texture(s.fill_texture, load_texture).fallback;
            let has_palette =
                !s.palette.is_empty() && !self.texture(s.palette, load_texture).fallback;
            let u: [f32; 20] = [
                s.fill[0],
                s.fill[1],
                s.fill[2],
                s.fill[3],
                s.edge[0],
                s.edge[1],
                s.edge[2],
                s.edge[3],
                s.uv_scale[0],
                s.uv_scale[1],
                s.uv_offset[0],
                s.uv_offset[1],
                s.eye[0],
                s.eye[1],
                s.eye[2],
                s.falloff,
                if has_palette { 1.0 } else { 0.0 },
                if has_fill { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ];
            if !has_fill {
                // The white 1×1 stands in for a missing fill texture.
                self.texture("", load_texture);
            }
            let device = self.rs.device.clone();
            let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sds-shell"),
                size: 80,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.rs.queue.write_buffer(&ubuf, 0, bytes(&u));
            let fill = &self.textures[if has_fill { s.fill_texture } else { "" }].view;
            let palette = if has_palette {
                &self.textures[s.palette].view
            } else {
                fill
            };
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("sds-shell-bind"),
                layout: &self.shell_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(fill),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(palette),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.clamp_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: ubuf.as_entire_binding(),
                    },
                ],
            });
            shells.push((s.mesh, bind));
        }

        let device = self.rs.device.clone();
        Self::line_buffer(&device, &mut self.lines_buf, frame.lines.len());
        Self::line_buffer(&device, &mut self.overlay_buf, frame.overlay.len());
        if !frame.lines.is_empty() {
            self.rs
                .queue
                .write_buffer(&self.lines_buf.as_ref().unwrap().0, 0, bytes(&frame.lines));
        }
        if !frame.overlay.is_empty() {
            self.rs.queue.write_buffer(
                &self.overlay_buf.as_ref().unwrap().0,
                0,
                bytes(&frame.overlay),
            );
        }

        // Effects: one vertex and one index buffer per frame, a draw range per batch.
        let mut fx_ranges: Vec<(String, u32, u32, i32)> = Vec::new();
        if !frame.fx.is_empty() {
            let mut verts: Vec<FxVertex> = Vec::new();
            let mut idx: Vec<u32> = Vec::new();
            for b in &frame.fx {
                if b.indices.is_empty() {
                    continue;
                }
                let base = verts.len() as i32;
                let first = idx.len() as u32;
                verts.extend_from_slice(&b.verts);
                idx.extend_from_slice(&b.indices);
                fx_ranges.push((
                    format!("{}|{}", b.texture, b.palette),
                    first,
                    b.indices.len() as u32,
                    base,
                ));
            }
            let grow = |slot: &mut Option<(wgpu::Buffer, usize)>,
                        bytes_len: usize,
                        usage: wgpu::BufferUsages,
                        device: &wgpu::Device| {
                if slot.as_ref().is_none_or(|(_, cap)| *cap < bytes_len) {
                    let cap = bytes_len.next_power_of_two().max(4096);
                    *slot = Some((
                        device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("sds-fx"),
                            size: cap as u64,
                            usage: usage | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        }),
                        cap,
                    ));
                }
            };
            grow(
                &mut self.fx_vbuf,
                std::mem::size_of_val(verts.as_slice()),
                wgpu::BufferUsages::VERTEX,
                &device,
            );
            grow(
                &mut self.fx_ibuf,
                idx.len() * 4,
                wgpu::BufferUsages::INDEX,
                &device,
            );
            if !verts.is_empty() {
                self.rs
                    .queue
                    .write_buffer(&self.fx_vbuf.as_ref().unwrap().0, 0, bytes(&verts));
                self.rs
                    .queue
                    .write_buffer(&self.fx_ibuf.as_ref().unwrap().0, 0, bytes(&idx));
            }
            for (key, ..) in &fx_ranges {
                if !self.fx_binds.contains_key(key) {
                    let (tex, pal) = key.split_once('|').unwrap_or((key.as_str(), ""));
                    self.texture(tex, load_texture);
                    self.texture(pal, load_texture);
                    let view = &self.textures[tex].view;
                    let pview = &self.textures[pal].view;
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("sds-fx-bind"),
                        layout: &self.fx_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&self.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(pview),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::Sampler(&self.clamp_sampler),
                            },
                        ],
                    });
                    self.fx_binds.insert(key.clone(), bind);
                }
            }
        }

        let target = self.target.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("sds-viewport"),
        });
        {
            let draw_opaque = |pass: &mut wgpu::RenderPass<'_>| {
                for m in frame
                    .meshes
                    .iter()
                    .filter(|m| !m.blend && !m.surface.additive)
                {
                    let c = &self.meshes[&m.id];
                    if c.icount == 0 {
                        continue;
                    }
                    pass.set_pipeline(
                        &self.prepass[(m.double_sided || m.alpha_test > 0.) as usize],
                    );
                    pass.set_bind_group(1, &c.bind, &[]);
                    pass.set_bind_group(2, &c.material, &[]);
                    pass.set_vertex_buffer(0, c.vbuf.slice(..));
                    pass.set_index_buffer(c.ibuf.slice(..), wgpu::IndexFormat::Uint16);
                    pass.draw_indexed(0..c.icount, 0, 0..1);
                }
            };
            self.shadows
                .draw(&mut encoder, &self.rs.queue, &cam, &lights, |pass, _| {
                    draw_opaque(pass)
                });
            let mut pass = aether_render::render::shadow::depth_pass(
                &mut encoder,
                &target.linear,
                &target.pre_depth,
                &self.camera_pre,
            );
            draw_opaque(&mut pass);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sds-scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.msaa,
                    resolve_target: Some(&target.hdr),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] * frame.clear_alpha,
                            g: clear[1] * frame.clear_alpha,
                            b: clear[2] * frame.clear_alpha,
                            a: frame.clear_alpha,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &target.camera, &[]);
            // Opaque first, then blended decals over them.
            for m in frame
                .meshes
                .iter()
                .filter(|m| !m.blend)
                .chain(frame.meshes.iter().filter(|m| m.blend))
            {
                let c = &self.meshes[&m.id];
                if c.icount == 0 {
                    continue;
                }
                // Skyrim bodies are single-sided; alpha-tested cards (hair) are not.
                pass.set_pipeline(if m.blend {
                    &self.mesh_pipeline_blend
                } else if m.alpha_test > 0.0 || m.double_sided {
                    &self.mesh_pipeline_2s
                } else {
                    &self.mesh_pipeline
                });
                pass.set_bind_group(1, &c.bind, &[]);
                pass.set_bind_group(2, &c.material, &[]);
                pass.set_bind_group(3, &c.aux, &[]);
                pass.set_vertex_buffer(0, c.vbuf.slice(..));
                pass.set_index_buffer(c.ibuf.slice(..), wgpu::IndexFormat::Uint16);
                pass.draw_indexed(0..c.icount, 0, 0..1);
            }
            pass.set_bind_group(0, &self.camera_bind, &[]);
            if !shells.is_empty() {
                pass.set_pipeline(&self.shell_pipeline);
                for (id, bind) in &shells {
                    let c = &self.meshes[id];
                    if c.icount == 0 {
                        continue;
                    }
                    pass.set_bind_group(1, bind, &[]);
                    pass.set_vertex_buffer(0, c.vbuf.slice(..));
                    pass.set_index_buffer(c.ibuf.slice(..), wgpu::IndexFormat::Uint16);
                    pass.draw_indexed(0..c.icount, 0, 0..1);
                }
            }
            if !fx_ranges.is_empty() {
                pass.set_pipeline(&self.fx_pipeline);
                pass.set_vertex_buffer(0, self.fx_vbuf.as_ref().unwrap().0.slice(..));
                pass.set_index_buffer(
                    self.fx_ibuf.as_ref().unwrap().0.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                for (tex, first, count, base) in &fx_ranges {
                    pass.set_bind_group(1, &self.fx_binds[tex], &[]);
                    pass.draw_indexed(*first..*first + *count, *base, 0..1);
                }
            }
            if !frame.lines.is_empty() {
                pass.set_pipeline(&self.line_pipeline);
                pass.set_vertex_buffer(0, self.lines_buf.as_ref().unwrap().0.slice(..));
                pass.draw(0..frame.lines.len() as u32, 0..1);
            }
        }
        self.display.draw(
            &mut encoder,
            &self.rs.queue,
            &target.input,
            &target.resolve,
            &optics,
        );
        // Keep editor colours outside auto exposure, fog and bloom.
        if !frame.overlay.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("studio-overlay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.resolve,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_bind_group(0, &self.camera_bind, &[]);
            pass.set_pipeline(&self.overlay_pipeline);
            pass.set_vertex_buffer(0, self.overlay_buf.as_ref().unwrap().0.slice(..));
            pass.draw(0..frame.overlay.len() as u32, 0..1);
        }
        self.rs.queue.submit(Some(encoder.finish()));
        target.egui_id
    }
}

impl Gpu {
    /// Render a frame offscreen and read it back as straight-alpha RGBA8
    /// (rows top to bottom). The viewport's own target is left untouched.
    pub fn capture(
        &mut self,
        size: (u32, u32),
        frame: &Frame,
        load_texture: &mut dyn FnMut(&str) -> Option<aether_core::preview::Pixels>,
    ) -> Vec<u8> {
        let size = (size.0.max(1), size.1.max(1));
        std::mem::swap(&mut self.target, &mut self.capture_target);
        self.render(size, frame, load_texture);
        std::mem::swap(&mut self.target, &mut self.capture_target);
        let target = self.capture_target.as_ref().unwrap();
        let device = &self.rs.device;
        let row = 4 * size.0;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sds-capture"),
            size: (padded * size.1) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("sds-capture"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.resolve_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        self.rs.queue.submit(Some(encoder.finish()));
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range();
        let mut out = Vec::with_capacity((row * size.1) as usize);
        for y in 0..size.1 {
            let r = &data[(y * padded) as usize..(y * padded + row) as usize];
            for px in r.chunks_exact(4) {
                // Premultiplied (blend state) to straight alpha.
                let a = px[3] as u32;
                if a == 0 {
                    out.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    let un = |c: u8| ((c as u32 * 255 + a / 2) / a).min(255) as u8;
                    out.extend_from_slice(&[un(px[0]), un(px[1]), un(px[2]), a as u8]);
                }
            }
        }
        drop(data);
        buf.unmap();
        out
    }
}

/// Box-filtered mip levels, full size first.
fn mip_chain(w: u32, h: u32, rgba: Vec<u8>) -> Vec<(u32, u32, Vec<u8>)> {
    let mut out = vec![(w, h, rgba)];
    loop {
        let (pw, ph, prev) = out.last().unwrap();
        let (pw, ph) = (*pw, *ph);
        if pw == 1 && ph == 1 {
            break;
        }
        let (nw, nh) = ((pw / 2).max(1), (ph / 2).max(1));
        let mut next = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(pw - 1);
                        let sy = (y * 2 + dy).min(ph - 1);
                        sum += prev[((sy * pw + sx) * 4 + c) as usize] as u32;
                    }
                    next[((y * nw + x) * 4 + c) as usize] = (sum / 4) as u8;
                }
            }
        }
        out.push((nw, nh, next));
    }
    out
}

// ---- camera maths (column-major, right-handed, Z up, wgpu depth 0..1) -----

pub fn mat_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut o = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            o[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    o
}

pub fn perspective(fovy: f32, aspect: f32, near: f32, far: f32) -> [f32; 16] {
    let f = 1.0 / (fovy * 0.5).tan();
    let mut m = [0.0; 16];
    m[0] = f / aspect;
    m[5] = f;
    m[10] = far / (near - far);
    m[11] = -1.0;
    m[14] = near * far / (near - far);
    m
}

pub fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [f32; 16] {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let norm = |v: [f32; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
        [v[0] / l, v[1] / l, v[2] / l]
    };
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let f = norm(sub(target, eye));
    let s = norm(cross(f, up));
    let u = cross(s, f);
    [
        s[0],
        u[0],
        -f[0],
        0.0, //
        s[1],
        u[1],
        -f[1],
        0.0, //
        s[2],
        u[2],
        -f[2],
        0.0, //
        -dot(s, eye),
        -dot(u, eye),
        dot(f, eye),
        1.0,
    ]
}

/// World point → normalized device coords (x, y in -1..1) and depth; None behind the camera.
pub fn project(m: &[f32; 16], p: [f32; 3]) -> Option<[f32; 3]> {
    let x = m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12];
    let y = m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13];
    let z = m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14];
    let w = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
    if w <= 1e-6 {
        return None;
    }
    Some([x / w, y / w, z / w])
}

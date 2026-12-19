use crate::{Finish, Group, Shape, smooth_corner};

const MAX_SHAPES: usize = 64;
const MAX_GROUPS: usize = 16;
const MAX_MIPS: usize = 6;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    viewport: [f32; 4],
    misc: [f32; 4],
    light: [f32; 4],
    mips: [[f32; 4]; MAX_MIPS],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ShapeGpu {
    center_half: [f32; 4],
    geom: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialGpu {
    optics: [f32; 4],
    lighting: [f32; 4],
    edge: [f32; 4],
    shadow: [f32; 4],
    light_a: [f32; 4],
    light_b: [f32; 4],
    dark_a: [f32; 4],
    dark_b: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GroupGpu {
    bounds: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DownParams {
    src_size: [f32; 2],
    dst_size: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Backdrop {
    size: [f32; 2],
    shift: f32,
    scene: f32,
    scale: f32,
    _pad: f32,
}

struct Pyramid {
    texture: wgpu::Texture,
    levels: Vec<Mip>,
}

struct Mip {
    view: wgpu::TextureView,
    params: wgpu::Buffer,
    size: (u32, u32),
}

struct Pipelines {
    blit: wgpu::RenderPipeline,
    down_first: wgpu::RenderPipeline,
    down_next: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    backdrop: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

/// Draws glass over a content texture.
///
/// `content` and the swapchain stay separate. Glass is drawn into an internal
/// target, then copied to `output`. A higher group that overlaps glass already
/// drawn samples that glass; other groups share the content pyramid.
pub struct Renderer {
    format: wgpu::TextureFormat,
    pipelines: Pipelines,
    globals: wgpu::Buffer,
    shapes: wgpu::Buffer,
    materials: wgpu::Buffer,
    groups: wgpu::Buffer,
    backdrop: wgpu::Buffer,
    frame: Option<wgpu::Texture>,
    layer: Option<wgpu::Texture>,
    pyramid: Option<Pyramid>,
    layer_pyramid: Option<Pyramid>,
    size: (u32, u32),
    pyramid_ready: bool,
}

impl Renderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let pyramid_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("liquid-glass pyramid"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/pyramid.wgsl").into()),
        });
        let glass_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("liquid-glass glass"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/glass.wgsl").into()),
        });
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("liquid-glass backdrop"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/backdrop.wgsl").into()),
        });
        let pipelines = Pipelines {
            blit: pipeline(
                device,
                &pyramid_shader,
                "vs",
                "fs_blit",
                format,
                false,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            down_first: pipeline(
                device,
                &pyramid_shader,
                "vs",
                "fs_first",
                wgpu::TextureFormat::Rgba16Float,
                false,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            down_next: pipeline(
                device,
                &pyramid_shader,
                "vs",
                "fs_next",
                wgpu::TextureFormat::Rgba16Float,
                false,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            glass: pipeline(
                device,
                &glass_shader,
                "vs_glass",
                "fs_glass",
                format,
                true,
                wgpu::PrimitiveTopology::TriangleStrip,
            ),
            backdrop: pipeline(
                device,
                &backdrop_shader,
                "vs",
                "fs",
                format,
                false,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("liquid-glass linear"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::FilterMode::Linear,
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                ..Default::default()
            }),
        };
        Self {
            format,
            pipelines,
            globals: uniform(
                device,
                "liquid-glass globals",
                std::mem::size_of::<Globals>(),
            ),
            shapes: storage(
                device,
                "liquid-glass shapes",
                std::mem::size_of::<ShapeGpu>() * MAX_SHAPES,
            ),
            materials: storage(
                device,
                "liquid-glass materials",
                std::mem::size_of::<MaterialGpu>() * MAX_SHAPES,
            ),
            groups: storage(
                device,
                "liquid-glass groups",
                std::mem::size_of::<GroupGpu>() * MAX_GROUPS,
            ),
            backdrop: uniform(
                device,
                "liquid-glass backdrop",
                std::mem::size_of::<Backdrop>(),
            ),
            frame: None,
            layer: None,
            pyramid: None,
            layer_pyramid: None,
            size: (0, 0),
            pyramid_ready: false,
        }
    }

    /// Paints a backdrop into `target`. Scene `0` is the survey chart. Scenes `1`–`3`
    /// are desktop screens. This stands in until a GPUI color target can be sampled.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_backdrop(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        scale: f32,
        shift: f32,
        scene: u32,
    ) {
        let params = Backdrop {
            size: [size.0 as f32, size.1 as f32],
            shift,
            scene: scene as f32,
            scale,
            _pad: 0.0,
        };
        queue.write_buffer(&self.backdrop, 0, bytemuck::bytes_of(&params));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("liquid-glass backdrop"),
            layout: &self.pipelines.backdrop.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.backdrop.as_entire_binding(),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("liquid-glass backdrop"),
            color_attachments: &[Some(attachment(
                target,
                wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            ))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&self.pipelines.backdrop);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Copies `content` into an internal target, draws `groups`, then copies the result to `output`.
    ///
    /// `content_changed` rebuilds the shared pyramid. Pass `false` while the backdrop texture holds still.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        content: &wgpu::TextureView,
        output: &wgpu::TextureView,
        size: (u32, u32),
        scale: f32,
        dark: bool,
        content_changed: bool,
        groups: &[Group],
    ) {
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        self.ensure(device, size);
        let scale = scale.max(0.5);
        let packed = pack(groups, scale, size);
        if packed.count > 0 {
            queue.write_buffer(&self.shapes, 0, bytemuck::cast_slice(&packed.shapes));
            queue.write_buffer(&self.materials, 0, bytemuck::cast_slice(&packed.materials));
            queue.write_buffer(&self.groups, 0, bytemuck::cast_slice(&packed.groups));
        }
        queue.write_buffer(
            &self.globals,
            0,
            bytemuck::bytes_of(&globals_for(size, scale, dark, &self.pyramid)),
        );

        let frame = self
            .frame
            .as_ref()
            .expect("frame")
            .create_view(&Default::default());
        // The copy covers every pixel, so Clear is safe and a fresh texture is not loaded uninitialized.
        self.blit(device, encoder, content, &frame);
        if packed.count == 0 {
            self.blit(device, encoder, &frame, output);
            return;
        }
        let content_pyramid = self
            .pyramid
            .as_ref()
            .expect("pyramid")
            .texture
            .create_view(&Default::default());
        if content_changed || !self.pyramid_ready {
            {
                let pyramid = self.pyramid.as_ref().expect("pyramid");
                build_pyramid(
                    device,
                    queue,
                    encoder,
                    &self.pipelines,
                    pyramid,
                    content,
                    size,
                );
            }
            self.pyramid_ready = true;
        }

        let mut covered: Option<[f32; 4]> = None;
        for (index, group) in packed.groups.iter().enumerate().take(packed.count) {
            let overlaps =
                covered.is_some_and(|below| intersects(expand(group.bounds, 2.0), below));
            if overlaps {
                let layer = self
                    .layer
                    .as_ref()
                    .expect("layer")
                    .create_view(&Default::default());
                self.blit(device, encoder, &frame, &layer);
                let pyramid_view = {
                    let pyramid = self.layer_pyramid.as_ref().expect("layer pyramid");
                    build_pyramid(
                        device,
                        queue,
                        encoder,
                        &self.pipelines,
                        pyramid,
                        &layer,
                        size,
                    );
                    pyramid.texture.create_view(&Default::default())
                };
                self.draw_group(device, encoder, &layer, &pyramid_view, &frame, index as u32);
            } else {
                self.draw_group(
                    device,
                    encoder,
                    content,
                    &content_pyramid,
                    &frame,
                    index as u32,
                );
            }
            covered = Some(match covered {
                Some(below) => union(below, group.bounds),
                None => group.bounds,
            });
        }
        self.blit(device, encoder, &frame, output);
    }

    fn ensure(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if self.size == size && self.frame.is_some() {
            return;
        }
        self.size = size;
        self.pyramid_ready = false;
        self.frame = Some(color_texture(
            device,
            "liquid-glass frame",
            size,
            self.format,
        ));
        self.layer = Some(color_texture(
            device,
            "liquid-glass layer",
            size,
            self.format,
        ));
        self.pyramid = Some(Pyramid::new(device, size));
        self.layer_pyramid = Some(Pyramid::new(device, size));
    }

    fn blit(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        dst: &wgpu::TextureView,
    ) {
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("liquid-glass blit"),
            layout: &self.pipelines.blit.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Sampler(&self.pipelines.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("liquid-glass blit"),
            color_attachments: &[Some(attachment(
                dst,
                wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            ))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&self.pipelines.blit);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn draw_group(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        pyramid: &wgpu::TextureView,
        dst: &wgpu::TextureView,
        index: u32,
    ) {
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("liquid-glass group"),
            layout: &self.pipelines.glass.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.shapes.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.groups.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.pipelines.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(src),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(pyramid),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.materials.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("liquid-glass group"),
            color_attachments: &[Some(attachment(dst, wgpu::LoadOp::Load))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&self.pipelines.glass);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..4, index..index + 1);
    }
}

impl Pyramid {
    fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let mut levels = Vec::new();
        let mut width = size.0.max(1);
        let mut height = size.1.max(1);
        for _ in 0..MAX_MIPS {
            width = width.div_ceil(2).max(1);
            height = height.div_ceil(2).max(1);
            levels.push((width, height));
            if width == 1 && height == 1 {
                break;
            }
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("liquid-glass pyramid"),
            size: wgpu::Extent3d {
                width: levels[0].0,
                height: levels[0].1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mips = levels
            .iter()
            .enumerate()
            .map(|(index, &(width, height))| {
                let params = uniform(
                    device,
                    "liquid-glass down",
                    std::mem::size_of::<DownParams>(),
                );
                Mip {
                    view: texture.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: index as u32,
                        mip_level_count: Some(1),
                        ..Default::default()
                    }),
                    params,
                    size: (width, height),
                }
            })
            .collect();
        Self {
            texture,
            levels: mips,
        }
    }
}

fn build_pyramid(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    pipelines: &Pipelines,
    pyramid: &Pyramid,
    src: &wgpu::TextureView,
    src_size: (u32, u32),
) {
    for (index, mip) in pyramid.levels.iter().enumerate() {
        let source_size = if index == 0 {
            src_size
        } else {
            pyramid.levels[index - 1].size
        };
        let params = DownParams {
            src_size: [source_size.0 as f32, source_size.1 as f32],
            dst_size: [mip.size.0 as f32, mip.size.1 as f32],
        };
        // Each mip has its own buffer. One shared buffer would keep only the last write,
        // because every write_buffer runs before the command buffer.
        queue.write_buffer(&mip.params, 0, bytemuck::bytes_of(&params));
        let source = if index == 0 {
            src
        } else {
            &pyramid.levels[index - 1].view
        };
        let pipeline = if index == 0 {
            &pipelines.down_first
        } else {
            &pipelines.down_next
        };
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("liquid-glass down"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Sampler(&pipelines.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: mip.params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("liquid-glass down"),
            color_attachments: &[Some(attachment(
                &mip.view,
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            ))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

struct Packed {
    shapes: Vec<ShapeGpu>,
    materials: Vec<MaterialGpu>,
    groups: Vec<GroupGpu>,
    count: usize,
}

fn pack(groups: &[Group], scale: f32, size: (u32, u32)) -> Packed {
    let mut shapes = Vec::new();
    let mut materials = Vec::new();
    let mut packed = Vec::new();
    let screen = [0.0, 0.0, size.0 as f32, size.1 as f32];
    for group in groups.iter().take(MAX_GROUPS) {
        let first = shapes.len();
        if first >= MAX_SHAPES {
            break;
        }
        let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        let mut reach = 4.0 * scale;
        for shape in group.shapes.iter().take(MAX_SHAPES - first) {
            let gpu = shape_gpu(shape, scale);
            let mat = material_gpu(shape, scale);
            reach = reach.max(mat.shadow[0].abs() + mat.shadow[1] * 2.5 + 3.0 * scale);
            let center = [gpu.center_half[0], gpu.center_half[1]];
            let half = [gpu.center_half[2], gpu.center_half[3]];
            bounds = union(
                bounds,
                [
                    center[0] - half[0],
                    center[1] - half[1],
                    center[0] + half[0],
                    center[1] + half[1],
                ],
            );
            shapes.push(gpu);
            materials.push(mat);
        }
        let count = shapes.len() - first;
        if count == 0 {
            continue;
        }
        let margin = reach + group.spacing.max(0.0) * scale;
        packed.push(GroupGpu {
            bounds: clamp_bounds(expand(bounds, margin), screen),
            params: [
                group.spacing.max(0.0) * scale,
                first as f32,
                count as f32,
                0.0,
            ],
        });
    }
    Packed {
        count: packed.len(),
        shapes,
        materials,
        groups: packed,
    }
}

fn shape_gpu(shape: &Shape, scale: f32) -> ShapeGpu {
    let half = [
        shape.size[0].abs() * 0.5 * scale,
        shape.size[1].abs() * 0.5 * scale,
    ];
    let budget = half[0].min(half[1]);
    let (extent, exponent) = smooth_corner(shape.radius.abs() * scale, shape.smoothing, budget);
    ShapeGpu {
        center_half: [
            shape.center[0] * scale,
            shape.center[1] * scale,
            half[0].max(extent),
            half[1].max(extent),
        ],
        geom: [
            extent,
            exponent,
            (shape.depth * scale).max(1.0),
            (0.52 * (shape.radius.abs() * scale).min(budget)).max(1.0),
        ],
    }
}

fn material_gpu(shape: &Shape, scale: f32) -> MaterialGpu {
    let s = scale.max(0.5);
    // light_a is lift, luminance, luminance mix, lighten. light_b is darken-to, darken.
    let (light_a, light_b, dark_a, dark_b, adapt) = match shape.finish {
        Finish::Clear => (
            [0.063_f32, 1.0, 0.04, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.063, 1.0, 0.04, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            0.0,
        ),
        Finish::Regular => (
            [0.0, 0.92, 0.22, 0.1],
            [0.8, 0.06, 0.0, 0.0],
            [0.03, 0.25, 0.2, 0.0],
            [0.0, 0.25, 0.0, 0.0],
            0.35,
        ),
    };
    let bend = if shape.bend > 0.0 {
        shape.bend
    } else {
        shape.radius.abs().min(22.0)
    };
    MaterialGpu {
        optics: [
            shape.refraction.clamp(0.0, 1.5),
            adapt,
            shape.dispersion.clamp(0.0, 1.0),
            (shape.frost.max(0.0) * 0.5 * s),
        ],
        lighting: [
            shape.splay.clamp(0.0, 1.0),
            shape.specular.clamp(0.0, 1.0),
            shape.rim.clamp(0.0, 1.0),
            shape.rim_shade.clamp(0.0, 1.0),
        ],
        edge: [0.0, shape.edge.clamp(0.0, 1.0), 0.0, 0.0],
        shadow: [
            7.0 * s,
            6.0 * s,
            shape.shadow.clamp(0.0, 1.0),
            bend.max(0.0) * s,
        ],
        light_a,
        light_b,
        dark_a,
        dark_b,
    }
}

fn globals_for(size: (u32, u32), scale: f32, dark: bool, pyramid: &Option<Pyramid>) -> Globals {
    let mut mips = [[0.0; 4]; MAX_MIPS];
    let mut count = 1.0;
    if let Some(pyramid) = pyramid {
        count = pyramid.levels.len() as f32;
        for (index, mip) in pyramid.levels.iter().enumerate() {
            mips[index] = [mip.size.0 as f32, mip.size.1 as f32, 0.0, 0.0];
        }
    }
    let (w, h) = (size.0 as f32, size.1 as f32);
    Globals {
        viewport: [w, h, 1.0 / w.max(1.0), 1.0 / h.max(1.0)],
        misc: [scale, count, if dark { 1.0 } else { 0.0 }, 0.0],
        // Light sits above the shape. Pixel y grows downward, so "up" is negative y.
        light: [0.34, -0.94, 0.0, 0.0],
        mips,
    }
}

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    vs: &str,
    fs: &str,
    format: wgpu::TextureFormat,
    blend: bool,
    topology: wgpu::PrimitiveTopology,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fs),
        layout: None,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vs),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: blend.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        multiview: None,
        cache: None,
    })
}

fn uniform(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.next_multiple_of(16) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn storage(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn color_texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
    }
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn expand(b: [f32; 4], by: f32) -> [f32; 4] {
    [b[0] - by, b[1] - by, b[2] + by, b[3] + by]
}

fn intersects(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn clamp_bounds(b: [f32; 4], screen: [f32; 4]) -> [f32; 4] {
    [
        b[0].max(screen[0]),
        b[1].max(screen[1]),
        b[2].min(screen[2]),
        b[3].min(screen[3]),
    ]
}

/// Renders one frame of [`crate::sample_scene`] and returns tightly packed RGBA8 bytes.
///
/// `None` means the machine has no GPU adapter. The chart shift moves the diagonal
/// and the color bands underneath the glass.
pub fn render_rgba(
    size: (u32, u32),
    scale: f32,
    shift: f32,
    dark: bool,
    scene: u32,
    groups: &[Group],
) -> Option<Vec<u8>> {
    let (device, queue) = pollster::block_on(adapter())?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&device, format);
    let content = color_texture(&device, "liquid-glass content", size, format);
    let output = color_texture(&device, "liquid-glass output", size, format);
    let content_view = content.create_view(&Default::default());
    let output_view = output.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.draw_backdrop(
        &device,
        &queue,
        &mut encoder,
        &content_view,
        size,
        scale,
        shift,
        scene,
    );
    renderer.render(
        &device,
        &queue,
        &mut encoder,
        &content_view,
        &output_view,
        size,
        scale,
        dark,
        true,
        groups,
    );
    let padded = (size.0 * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("liquid-glass readback"),
        size: u64::from(padded) * u64::from(size.1),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &output,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(size.1),
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).ok();
    });
    device
        .poll(wgpu::PollType::Wait)
        .expect("wait for the readback");
    receiver.recv().ok()?.ok()?;
    let mapped = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((size.0 * size.1 * 4) as usize);
    for row in 0..size.1 {
        let start = (row * padded) as usize;
        pixels.extend_from_slice(&mapped[start..start + (size.0 * 4) as usize]);
    }
    drop(mapped);
    readback.unmap();
    Some(pixels)
}

async fn adapter() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..Default::default()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })
        .await
        .ok()?;
    adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("liquid-glass"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: Default::default(),
            trace: wgpu::Trace::Off,
        })
        .await
        .ok()
}

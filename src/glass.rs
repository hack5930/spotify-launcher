//! Liquid glass, drawn with a small GPU program (`glass.wgsl`).
//!
//! The glass does not copy the screen. It draws the same scene again, bent, so it can
//! bend the cover and the background but not text below it.

use std::cell::Cell;
use std::sync::Arc;

use eframe::egui::{self, Color32, ColorImage, Painter, Rect};
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use eframe::wgpu::{self, util::DeviceExt};

/// Windows 11 rounds windows by this much.
const WINDOW_RADIUS: f32 = 8.0;
const FLOATS: usize = 24;

/// The cover in ever smaller sizes, and a very blurred copy.
pub struct Layers {
    pub sizes: Vec<ColorImage>,
    pub blur: ColorImage,
}

#[derive(Clone, Copy)]
pub struct Look {
    pub radius: f32,
    pub tint: Color32,
    /// How much of the tint is always there, from 0 to 1.
    pub strength: f32,
    pub glow: f32,
    pub shadow: bool,
}

impl Look {
    /// Big surfaces with text on them.
    pub fn panel(radius: f32) -> Self {
        Self {
            radius,
            tint: Color32::from_rgb(16, 17, 22),
            strength: 0.0,
            glow: 0.0,
            shadow: true,
        }
    }

    /// Small controls on top of panels. `glow` is for hover and press.
    pub fn control(glow: f32) -> Self {
        Self {
            radius: 1000.0,
            tint: Color32::WHITE,
            strength: 0.16,
            glow,
            shadow: false,
        }
    }

    pub fn coloured(tint: Color32, glow: f32) -> Self {
        Self {
            radius: 1000.0,
            tint,
            strength: 0.72,
            glow,
            shadow: true,
        }
    }
}

struct Scene {
    screen: Rect,
    time: f32,
    cover: Option<Rect>,
    layers: Option<Arc<Layers>>,
    shade: f32,
}

pub struct Glass {
    on_gpu: bool,
    scene: Scene,
    used: Cell<usize>,
    /// 0 is more clear, 1 is more tinted.
    pub level: f32,
}

impl Glass {
    pub fn new(cc: &eframe::CreationContext<'_>, level: f32) -> Self {
        if let Some(state) = &cc.wgpu_render_state {
            let gpu = Gpu::new(&state.device, state.target_format);
            state.renderer.write().callback_resources.insert(gpu);
        }
        Self {
            on_gpu: cc.wgpu_render_state.is_some(),
            scene: Scene {
                screen: Rect::ZERO,
                time: 0.0,
                cover: None,
                layers: None,
                shade: 0.0,
            },
            used: Cell::new(0),
            level,
        }
    }

    /// Starts a frame and draws everything that lies behind the glass.
    pub fn begin(
        &mut self,
        painter: &Painter,
        screen: Rect,
        time: f32,
        cover: Option<Rect>,
        layers: Option<Arc<Layers>>,
        shade: f32,
    ) {
        self.used.set(0);
        self.scene = Scene {
            screen,
            time,
            cover: cover.filter(|_| layers.is_some()),
            layers,
            shade,
        };
        if self.on_gpu {
            self.add(painter, screen, 0.0, Look::panel(0.0), 0.0, 0.0);
        } else {
            painter.rect_filled(screen, 0.0, Color32::from_rgb(20, 30, 34));
        }
    }

    pub fn draw(&self, painter: &Painter, rect: Rect, look: Look) {
        if !self.on_gpu {
            let color = look
                .tint
                .gamma_multiply(0.25 + look.strength * 0.6 + look.glow * 0.1);
            painter.rect_filled(rect, look.radius.min(rect.height() / 2.0), color);
            return;
        }
        let small = look.strength > 0.0;
        let tint = if small {
            look.strength
        } else {
            0.10 + 0.62 * self.level
        };
        let frost = (2.0 + 12.0 * self.level) * if small { 0.4 } else { 1.0 };
        self.add(painter, rect, 1.0, look, tint, frost);
    }

    /// The edge of the window itself, as thick glass.
    pub fn window_rim(&self, painter: &Painter) {
        if self.on_gpu {
            let look = Look {
                shadow: false,
                ..Look::panel(WINDOW_RADIUS)
            };
            self.add(painter, self.scene.screen, 2.0, look, 0.0, 0.0);
        }
    }

    fn add(&self, painter: &Painter, rect: Rect, kind: f32, look: Look, tint: f32, frost: f32) {
        let s = &self.scene;
        let origin = s.screen.min;
        let cover = s
            .cover
            .unwrap_or(Rect::from_min_size(origin, egui::Vec2::ZERO));
        let [r, g, b, _] = look.tint.to_normalized_gamma_f32();
        let values: [f32; FLOATS] = [
            s.screen.width(),
            s.screen.height(),
            s.time,
            kind,
            rect.left() - origin.x,
            rect.top() - origin.y,
            rect.width(),
            rect.height(),
            cover.left() - origin.x,
            cover.top() - origin.y,
            cover.width(),
            cover.height(),
            r,
            g,
            b,
            tint,
            look.radius,
            frost,
            s.shade,
            look.glow,
            22.0,
            painter.ctx().pixels_per_point(),
            if look.shadow && kind > 0.5 { 1.0 } else { 0.0 },
            if s.layers.is_some() { 1.0 } else { 0.0 },
        ];
        let slot = self.used.get();
        self.used.set(slot + 1);
        painter.add(egui_wgpu::Callback::new_paint_callback(
            s.screen,
            Piece {
                slot,
                values,
                layers: s.layers.clone(),
            },
        ));
    }
}

struct Piece {
    slot: usize,
    values: [f32; FLOATS],
    layers: Option<Arc<Layers>>,
}

impl CallbackTrait for Piece {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(gpu) = resources.get_mut::<Gpu>() {
            gpu.show(device, queue, self.layers.as_ref());
            gpu.write(device, queue, self.slot, &self.values);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(gpu) = resources.get::<Gpu>() else {
            return;
        };
        if let (Some((_, uniforms)), Some(maps)) = (gpu.slots.get(self.slot), &gpu.maps) {
            pass.set_pipeline(&gpu.pipeline);
            pass.set_bind_group(0, uniforms, &[]);
            pass.set_bind_group(1, maps, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}

struct Gpu {
    pipeline: wgpu::RenderPipeline,
    uniform_layout: wgpu::BindGroupLayout,
    map_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    slots: Vec<(wgpu::Buffer, wgpu::BindGroup)>,
    maps: Option<wgpu::BindGroup>,
    shown: Option<Arc<Layers>>,
}

impl Gpu {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glass"),
            source: wgpu::ShaderSource::Wgsl(include_str!("glass.wgsl").into()),
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let map = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let map_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass maps"),
            entries: &[
                map(0),
                map(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glass"),
            bind_group_layouts: &[Some(&uniform_layout), Some(&map_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glass"),
            address_mode_u: wgpu::AddressMode::MirrorRepeat,
            address_mode_v: wgpu::AddressMode::MirrorRepeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            uniform_layout,
            map_layout,
            sampler,
            slots: Vec::new(),
            maps: None,
            shown: None,
        }
    }

    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, slot: usize, values: &[f32]) {
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
        while self.slots.len() <= slot {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glass"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("glass"),
                layout: &self.uniform_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.slots.push((buffer, group));
        }
        queue.write_buffer(&self.slots[slot].0, 0, &bytes);
    }

    /// Sends the cover to the GPU when it changed.
    fn show(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, layers: Option<&Arc<Layers>>) {
        let same = match (&self.shown, layers) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same && self.maps.is_some() {
            return;
        }
        let empty = [ColorImage::filled([1, 1], Color32::BLACK)];
        let (sizes, blur) = match layers {
            Some(l) => (l.sizes.as_slice(), std::slice::from_ref(&l.blur)),
            None => (&empty[..], &empty[..]),
        };
        let cover = upload(device, queue, sizes);
        let blur = upload(device, queue, blur);
        self.maps = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass maps"),
            layout: &self.map_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&cover),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&blur),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        }));
        self.shown = layers.cloned();
    }
}

fn upload(device: &wgpu::Device, queue: &wgpu::Queue, sizes: &[ColorImage]) -> wgpu::TextureView {
    let [width, height] = sizes[0].resolution();
    let bytes: Vec<u8> = sizes
        .iter()
        .flat_map(|s| s.pixels().iter().flat_map(|p| p.to_array()))
        .collect();
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("cover"),
            size: wgpu::Extent3d {
                width: width as u32,
                height: height as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: sizes.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Not sRGB: egui mixes colours the same way.
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &bytes,
    );
    texture.create_view(&Default::default())
}

//! Opens a window on one desktop scene at a time.
//!
//! 1 资料库, 2 项目与侧栏, 3 筛选菜单, 0 the survey chart.
//! Left and right move between the three screens. Space pauses the motion.
//! Esc closes the window.

use std::sync::Arc;
use std::time::Instant;

use liquid_glass::{Renderer, desktop_scene, scene_name};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

fn step_scene(gpu: Option<&Gpu>, delta: i32) -> u32 {
    let current = gpu.map(|gpu| gpu.scene).unwrap_or(1).clamp(1, 3) as i32;
    ((current - 1 + delta).rem_euclid(3) + 1) as u32
}

fn main() {
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App::default();
    event_loop.run_app(&mut app).expect("window");
}

#[derive(Default)]
struct App {
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    content: wgpu::Texture,
    paused: bool,
    last: Instant,
    shift: f32,
    scene: u32,
    scene_changed: bool,
    titled: bool,
}

impl Gpu {
    fn new(window: Arc<Window>) -> Self {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            ..Default::default()
        });
        let surface = instance.create_surface(window.clone()).expect("surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .expect("adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("liquid-glass preview"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: Default::default(),
            trace: wgpu::Trace::Off,
        }))
        .expect("device");
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|format| format.is_srgb())
            .unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        let renderer = Renderer::new(&device, format);
        let content = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview content"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Self {
            surface,
            device,
            queue,
            config,
            renderer,
            content,
            paused: false,
            last: Instant::now(),
            shift: 0.0,
            scene: 1,
            scene_changed: true,
            titled: false,
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.content = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview content"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
    }

    fn frame(&mut self, window: &Window) {
        let size = (self.config.width, self.config.height);
        let now = Instant::now();
        if !self.paused {
            self.shift += now.duration_since(self.last).as_secs_f32() * 0.08;
        }
        self.last = now;
        let content = self.content.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if self.scene_changed || !self.titled {
            window.set_title(&format!("Liquid Glass · {}", scene_name(self.scene)));
            self.titled = true;
        }
        let scene = self.scene;
        let changed = !self.paused || self.scene_changed;
        self.scene_changed = false;
        self.renderer.draw_backdrop(
            &self.device,
            &self.queue,
            &mut encoder,
            &content,
            size,
            window.scale_factor() as f32,
            self.shift,
            scene,
        );
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost) | Err(wgpu::SurfaceError::Outdated) => {
                self.resize(size.0, size.1);
                return;
            }
            Err(error) => {
                eprintln!("surface: {error}");
                return;
            }
        };
        let output = frame.texture.create_view(&Default::default());
        let scale = window.scale_factor() as f32;
        self.renderer.render(
            &self.device,
            &self.queue,
            &mut encoder,
            &content,
            &output,
            size,
            scale,
            false,
            changed,
            &desktop_scene(scene, size, scale),
        );
        self.queue.submit([encoder.finish()]);
        frame.present();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("Liquid Glass")
                        .with_inner_size(winit::dpi::LogicalSize::new(960.0, 600.0)),
                )
                .expect("create window"),
        );
        self.gpu = Some(Gpu::new(window.clone()));
        self.window = Some(window);
        eprintln!("1 资料库  2 项目与侧栏  3 筛选菜单  0 色带  ←→ 切换  空格暂停  Esc 关闭");
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let Some(window) = &self.window else { return };
                if let Some(gpu) = &mut self.gpu {
                    gpu.frame(window);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) => event_loop.exit(),
                    PhysicalKey::Code(KeyCode::Space) => {
                        if let Some(gpu) = &mut self.gpu {
                            gpu.paused = !gpu.paused;
                            gpu.last = Instant::now();
                        }
                    }
                    PhysicalKey::Code(key) => {
                        let next = match key {
                            KeyCode::Digit0 => Some(0),
                            KeyCode::Digit1 => Some(1),
                            KeyCode::Digit2 => Some(2),
                            KeyCode::Digit3 => Some(3),
                            KeyCode::ArrowRight => Some(step_scene(self.gpu.as_ref(), 1)),
                            KeyCode::ArrowLeft => Some(step_scene(self.gpu.as_ref(), -1)),
                            _ => None,
                        };
                        if let Some(scene) = next
                            && let Some(gpu) = &mut self.gpu
                            && gpu.scene != scene
                        {
                            gpu.scene = scene;
                            gpu.scene_changed = true;
                            eprintln!("{}", scene_name(scene));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

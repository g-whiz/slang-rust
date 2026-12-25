//! The window of the example `windowed-renderer` on the backend `wgpu`, which
//! draws into the textures of a wgpu surface.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use winit::dpi::PhysicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::format::colour_format;
use crate::report::report;
use crate::scene::Scene;

/// The window with its wgpu surface and device, and the scene that the example
/// draws into it.
pub(crate) struct State {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    wgpu_device: wgpu::Device,
    queue: wgpu::Queue,
    device: slango::Device,
    scene: Scene,
}

impl State {
    /// Opens the window, creates the device and the surface, and loads the
    /// scene from the Slang file at `file`.
    pub(crate) fn new(event_loop: &ActiveEventLoop, file: &Path) -> Result<Self, Box<dyn Error>> {
        let attributes = Window::default_attributes().with_title("slango windowed renderer");
        let window = Arc::new(event_loop.create_window(attributes)?);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(Arc::clone(&window)))
        });
        let surface = instance.create_surface(Arc::clone(&window))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..wgpu::RequestAdapterOptions::default()
        }))?;
        eprintln!("running on {}", adapter.get_info().name);
        let (wgpu_device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
        let device = slango::wgpu_30::from_device_and_queue(wgpu_device.clone(), queue.clone());

        let formats = surface.get_capabilities(&adapter).formats;
        let (format, colour_format) = colour_format(&formats).ok_or_else(|| {
            format!("the surface offers the formats {formats:?}, of which slango supports none")
        })?;
        let PhysicalSize { width, height } = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or("the surface is not supported by the adapter")?;
        config.format = format;
        surface.configure(&wgpu_device, &config);

        let scene = Scene::new(&device, file, colour_format)?;
        Ok(Self {
            window,
            surface,
            config,
            wgpu_device,
            queue,
            device,
            scene,
        })
    }

    /// Returns the window.
    pub(crate) fn window(&self) -> &Window {
        &self.window
    }

    /// Configures the surface for a window of `size`, unless it is zero.
    pub(crate) fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width > 0 && size.height > 0 {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.wgpu_device, &self.config);
        }
    }

    /// Loads the scene again when its file has changed, draws it rotated by
    /// `angle` in radians, and returns whether it presented the frame.
    pub(crate) fn frame(&mut self, angle: f32) -> Result<bool, Box<dyn Error>> {
        match self.scene.reload_if_changed() {
            Ok(true) => eprintln!("reloaded the shader"),
            Ok(false) => {}
            Err(error) => report(&error),
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.resize(self.window.inner_size());
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("wgpu rejected the surface texture of a frame".into());
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let target = slango::wgpu_30::texture_from_view(&self.device, &view)?;
        self.scene.draw(&target, angle)?;
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(true)
    }
}

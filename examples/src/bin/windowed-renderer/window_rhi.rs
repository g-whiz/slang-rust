//! The window of the example `windowed-renderer` on the backend `rhi`, which
//! draws into a texture and presents it on a surface of slang-rhi.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use slango::rhi::slang_rhi::{PresentStatus, Surface, SurfaceDesc};
use slango::{ColourFormat, Device, DeviceOptions, Texture};
use winit::dpi::PhysicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::report::report;
use crate::scene::Scene;

/// The format of the texture that the scene is drawn into, which keeps the
/// linear colours of the shader in the sRGB encoding, as a surface shows
/// them.
const TARGET_FORMAT: ColourFormat = ColourFormat::Rgba8UnormSrgb;

/// The window with its surface and device, and the scene that the example
/// draws into it.
pub(crate) struct State {
    window: Arc<Window>,
    surface: Surface,
    device: Device,
    scene: Scene,
    size: PhysicalSize<u32>,
    /// The texture that the scene is drawn into, of the size for which the
    /// surface is configured, or `None` before the surface is configured and
    /// when it has to be configured again.
    target: Option<Texture>,
}

impl State {
    /// Opens the window, creates the device and the surface, and loads the
    /// scene from the Slang file at `file`.
    pub(crate) fn new(event_loop: &ActiveEventLoop, file: &Path) -> Result<Self, Box<dyn Error>> {
        let attributes = Window::default_attributes().with_title("slango windowed renderer");
        let window = Arc::new(event_loop.create_window(attributes)?);
        let device = Device::new(&DeviceOptions::default())?;
        eprintln!("running on {}", device.adapter_name());
        let surface = slango::rhi::device(&device).create_surface(Arc::clone(&window))?;
        let scene = Scene::new(&device, file, TARGET_FORMAT)?;
        Ok(Self {
            size: window.inner_size(),
            window,
            surface,
            device,
            scene,
            target: None,
        })
    }

    /// Returns the window.
    pub(crate) fn window(&self) -> &Window {
        &self.window
    }

    /// Makes the next frame configure the surface for a window of `size`.
    pub(crate) fn resize(&mut self, size: PhysicalSize<u32>) {
        self.size = size;
        self.target = None;
    }

    /// Loads the scene again when its file has changed, draws it rotated by
    /// `angle` in radians, and returns whether it presented the frame.
    pub(crate) fn frame(&mut self, angle: f32) -> Result<bool, Box<dyn Error>> {
        match self.scene.reload_if_changed() {
            Ok(true) => eprintln!("reloaded the shader"),
            Ok(false) => {}
            Err(error) => report(&error),
        }
        if self.size.width == 0 || self.size.height == 0 {
            return Ok(false);
        }
        let target = match self.target.take() {
            Some(target) => target,
            None => self.configure()?,
        };
        self.scene.draw(&target, angle)?;
        self.window.pre_present_notify();
        let status = self.surface.present(slango::rhi::texture(&target))?;
        let presented = status == PresentStatus::Presented;
        if presented {
            self.target = Some(target);
        } else {
            self.size = self.window.inner_size();
        }
        Ok(presented)
    }

    /// Configures the surface for the size of the window, and returns a new
    /// texture of that size to draw into.
    fn configure(&mut self) -> Result<Texture, Box<dyn Error>> {
        let size = self.size.into();
        self.surface.configure(&SurfaceDesc::new(size))?;
        Ok(Texture::zeroed(&self.device, size, TARGET_FORMAT.into())?)
    }
}

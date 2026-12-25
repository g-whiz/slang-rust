//! The test of a surface on a real window of winit, on the display that
//! `WAYLAND_DISPLAY` or `DISPLAY` names on Linux and on the desktop on
//! Windows.

use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slang_rhi::{
    Device, ErrorKind, Format, Operation, PresentStatus, Surface, SurfaceDesc, Texture,
    TextureDesc, TextureUsage,
};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::platform::pump_events::EventLoopExtPumpEvents as _;
use winit::window::{Window, WindowId};

use crate::common::{open, options};

/// The environment variable that lets the test open a window, which no
/// recipe sets.
const REQUIRE_DISPLAY: &str = "SLANG_RUST_REQUIRE_DISPLAY";

/// How long the test waits for the window system to answer.
const PATIENCE: Duration = Duration::from_secs(10);

/// The window of the test, which exists once the event loop has resumed.
#[derive(Default)]
struct App {
    window: Option<Arc<Window>>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let attributes = Window::default_attributes()
            .with_title("slang-rhi surface test")
            .with_inner_size(PhysicalSize::new(320_u32, 240_u32));
        let window = event_loop
            .create_window(attributes)
            .expect("the window system creates a window");
        self.window = Some(Arc::new(window));
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

/// Returns an event loop that runs on the thread of a test.
fn event_loop() -> EventLoop<()> {
    let mut builder = EventLoop::builder();
    #[cfg(not(windows))]
    {
        use winit::platform::{wayland, x11};

        wayland::EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
        x11::EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
    }
    #[cfg(windows)]
    winit::platform::windows::EventLoopBuilderExtWindows::with_any_thread(&mut builder, true);
    builder.build().unwrap_or_else(|error| {
        panic!("{REQUIRE_DISPLAY} is 1, and winit finds no display: {error}")
    })
}

/// Handles the events of the window until `done` returns true, and fails the
/// test when that takes too long.
fn pump_until(
    event_loop: &mut EventLoop<()>,
    app: &mut App,
    what: &str,
    done: impl Fn(&App) -> bool,
) {
    let start = Instant::now();
    while !done(app) {
        assert!(start.elapsed() < PATIENCE, "{what} did not happen");
        event_loop.pump_app_events(Some(Duration::from_millis(10)), app);
    }
}

fn inner_size(window: &Window) -> [u32; 2] {
    let size = window.inner_size();
    [size.width, size.height]
}

/// Creates a texture of 2 by 2 texels, red and green over blue and white.
fn picture(device: &Device, usage: TextureUsage) -> Texture {
    let texels = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    device
        .create_texture(
            &TextureDesc::new([2, 2], Format::Rgba8UnormSrgb, usage),
            Some(&texels),
        )
        .expect("slang-rhi creates the texture")
}

/// Presents `texture` until the window has received `frames` images,
/// configures the surface again whenever it is outdated, and returns how
/// often that happened.
fn present_frames(
    (event_loop, app): (&mut EventLoop<()>, &mut App),
    surface: &mut Surface,
    texture: &Texture,
    desc: impl Fn([u32; 2]) -> SurfaceDesc,
    frames: u32,
) -> u32 {
    let start = Instant::now();
    let (mut presented, mut outdated) = (0, 0);
    while presented < frames {
        assert!(
            start.elapsed() < PATIENCE * 3,
            "the window received {presented} of {frames} images"
        );
        event_loop.pump_app_events(Some(Duration::ZERO), app);
        match surface.present(texture).expect("the surface presents") {
            PresentStatus::Presented => presented += 1,
            PresentStatus::Outdated => {
                outdated += 1;
                let window = app.window.as_ref().expect("the window lives");
                surface
                    .configure(&desc(inner_size(window)))
                    .expect("the surface takes the current size");
            }
            other => panic!("an unknown status: {other:?}"),
        }
    }
    outdated
}

/// Presents `texture` in every format of `surface`, whose window has the size
/// `size`, without vertical synchronization and with two images.
fn present_every_format(
    (event_loop, app): (&mut EventLoop<()>, &mut App),
    surface: &mut Surface,
    texture: &Texture,
    size: [u32; 2],
) {
    for format in surface.formats().to_vec() {
        let desc = |size| {
            SurfaceDesc::new(size)
                .with_format(format)
                .with_vsync(false)
                .with_image_count(2)
        };
        surface
            .configure(&desc(size))
            .expect("the surface takes each of its formats");
        present_frames((&mut *event_loop, &mut *app), surface, texture, desc, 30);
    }
}

#[test]
fn a_surface_presents_frames_to_a_window_before_and_after_a_resize() {
    if std::env::var_os(REQUIRE_DISPLAY).is_none_or(|value| value != "1") {
        let _ignored = writeln!(
            std::io::stderr(),
            "slang-rhi surface test skipped: a_surface_presents_frames_to_a_window_before_and_after_a_resize opens a window only when {REQUIRE_DISPLAY} is 1"
        );
        return;
    }
    let mut event_loop = event_loop();
    let mut app = App::default();
    pump_until(&mut event_loop, &mut app, "the window", |app| {
        app.window.is_some()
    });
    let window = Arc::clone(app.window.as_ref().expect("the window exists"));

    let (options, messages) = options(false);
    let device = open(&options);
    let texture = picture(&device, TextureUsage::SHADER_RESOURCE);
    let mut surface = device
        .create_surface(Arc::clone(&window))
        .expect("the device presents to the window");
    let _ignored = writeln!(
        std::io::stderr(),
        "the surface offers {:?} and prefers {:?}",
        surface.formats(),
        surface.preferred_format()
    );
    assert!(surface.formats().contains(&surface.preferred_format()));

    let refused = surface.present(&texture).expect_err("no configuration");
    assert_eq!(refused.kind(), ErrorKind::InvalidArgument);
    assert_eq!(refused.operation(), Operation::Present);
    let empty = surface
        .configure(&SurfaceDesc::new([0, 240]))
        .expect_err("an empty size");
    assert_eq!(empty.kind(), ErrorKind::InvalidArgument);
    assert_eq!(surface.size(), None);

    let first = inner_size(&window);
    surface
        .configure(&SurfaceDesc::new(first))
        .expect("the surface takes the size of the window");
    assert_eq!(surface.size(), Some(first));
    let wrong = picture(&device, TextureUsage::COPY_SOURCE);
    let refused = surface.present(&wrong).expect_err("no shader reads it");
    assert_eq!(refused.kind(), ErrorKind::InvalidArgument);
    let before = present_frames(
        (&mut event_loop, &mut app),
        &mut surface,
        &texture,
        SurfaceDesc::new,
        90,
    );

    let wanted = [480, 200];
    let _immediate = window.request_inner_size(PhysicalSize::new(wanted[0], wanted[1]));
    pump_until(&mut event_loop, &mut app, "the resize", |app| {
        app.window
            .as_ref()
            .is_some_and(|window| inner_size(window) == wanted)
    });
    let after = present_frames(
        (&mut event_loop, &mut app),
        &mut surface,
        &texture,
        SurfaceDesc::new,
        3,
    );
    surface
        .configure(&SurfaceDesc::new(wanted))
        .expect("the surface takes the new size");
    assert_eq!(surface.size(), Some(wanted));
    let steady = present_frames(
        (&mut event_loop, &mut app),
        &mut surface,
        &texture,
        SurfaceDesc::new,
        90,
    );
    assert_eq!(surface.size(), Some(wanted));
    assert_eq!(steady, 0, "the surface has the size of the window");

    present_every_format((&mut event_loop, &mut app), &mut surface, &texture, wanted);
    let _ignored = writeln!(
        std::io::stderr(),
        "the surface was outdated {before} times before the resize and {after} times after it"
    );

    drop(surface);
    assert_eq!(
        Arc::strong_count(&window),
        2,
        "the surface drops its window"
    );
    assert_eq!(messages.errors(), []);
}

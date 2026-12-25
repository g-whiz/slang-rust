//! Draws a rotating, textured quad in a window with a render pipeline of
//! `slango`, and reloads its Slang file whenever the file changes.
//!
//! The example shows how `slango` draws into a window that the program owns.
//! The window and the frame loop are the example's own winit code, and the
//! example has one module for each backend of `slango`:
//!
//! - With the feature `wgpu`, which is on by default, the wgpu surface, the
//!   adapter, and the device are the example's own too. It hands the wgpu
//!   device and its queue to `slango` with
//!   `slango::wgpu_30::from_device_and_queue`. In each frame, it wraps the view
//!   of the surface texture with `slango::wgpu_30::texture_from_view` and draws
//!   into it.
//! - With the feature `rhi`, `slango` creates the device, and the example
//!   creates a surface of slang-rhi for the window on the device that
//!   `slango::rhi::device` returns. In each frame, it draws into a texture of
//!   the size of the window and presents it.
//!
//! The example loads the Slang file given on the command line, and creates a
//! render pipeline from its vertex entry point `vsMain` and its fragment entry
//! point `fsMain`. It draws a quad with an index buffer and a checkerboard
//! texture, rotated by a `float4x4` transform whose angle grows with time.
//!
//! Before each frame, the example compares the modification time of the Slang
//! file with the one it loaded. When the time changed, it loads the file and
//! creates the pipeline again. When either fails, it prints the error and each
//! error that caused it on standard error and keeps drawing with the old
//! pipeline, so a shader can be edited while the window shows the result of
//! each save. With the feature `wgpu`, each reload creates a Slang global
//! session, which takes about a tenth of a second. When the example cannot
//! draw a frame, as for a window that is hidden or has a size of zero, it
//! tries again a tenth of a second later instead of at once.
//!
//! Run it from the root of the workspace on the sample shader, on a desktop
//! with a display:
//!
//! ```sh
//! cargo run -p slang-rust-examples --bin windowed-renderer -- examples/shaders/textured-quad.slang
//! ```
//!
//! This command runs it on the backend `rhi`, whose first build compiles Slang
//! and slang-rhi from source:
//!
//! ```sh
//! cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin windowed-renderer -- examples/shaders/textured-quad.slang
//! ```
//!
//! With `--frames N`, the example closes the window after `N` frames, prints
//! one line on standard output, and exits, so that it runs without a person.
//! When it then draws no frame for ten seconds, as with a window that is
//! hidden or has a size of zero, it exits with an error instead of waiting.
//! The program needs a GPU driver or a software driver, such as lavapipe on
//! Linux. With the feature `wgpu`, it loads the Slang shared library of the
//! Vulkan SDK when it starts, so `$VULKAN_SDK/lib` has to be on
//! `LD_LIBRARY_PATH` on Linux or on `DYLD_LIBRARY_PATH` on macOS, and the
//! SDK's `Bin` directory on `PATH` on Windows.

#![expect(
    clippy::print_stdout,
    reason = "the example prints the number of frames that it drew on standard output"
)]
#![expect(
    clippy::print_stderr,
    reason = "the example prints the adapter, its reloads, and its errors on standard error"
)]

#[cfg(feature = "wgpu")]
mod format;
#[path = "../../shared/frames.rs"]
mod frames;
#[path = "../../shared/report.rs"]
mod report;
mod retry;
mod scene;
#[path = "../../shared/watched.rs"]
mod watched;
#[cfg(feature = "rhi")]
mod window_rhi;
#[cfg(feature = "wgpu")]
mod window_wgpu;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

use crate::frames::{Frames, OPTIONS, parse_args};
use crate::report::report;
use crate::retry::Retry;
#[cfg(feature = "rhi")]
use crate::window_rhi::State;
#[cfg(feature = "wgpu")]
use crate::window_wgpu::State;

const USAGE: &str = "\
Usage: windowed-renderer [--frames N] <FILE>

Draws a rotating, textured quad in a window with the entry points vsMain and
fsMain of the Slang file FILE, and loads FILE again whenever it changes.
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(&*error);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let Some(args) = parse_args(std::env::args_os().skip(1))? else {
        print!("{USAGE}{OPTIONS}");
        return Ok(());
    };

    let mut app = App {
        file: args.file,
        frames: Frames::new(args.frames, Instant::now()),
        start: Instant::now(),
        retry: Retry::default(),
        state: None,
        error: None,
    };
    let looped = EventLoop::new()?.run_app(&mut app);
    if let Some(error) = app.error {
        return Err(error);
    }
    looped?;
    if let Some(summary) = app.frames.summary() {
        println!("{summary}");
    }
    Ok(())
}

struct App {
    file: PathBuf,
    frames: Frames,
    start: Instant,
    retry: Retry,
    state: Option<State>,
    error: Option<Box<dyn Error>>,
}

impl App {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: Box<dyn Error>) {
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_none() {
            match State::new(event_loop, &self.file) {
                Ok(state) => {
                    self.state = Some(state);
                    self.frames.start(Instant::now());
                }
                Err(error) => self.fail(event_loop, error),
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => state.resize(size),
            WindowEvent::RedrawRequested => {
                let angle = self.start.elapsed().as_secs_f32() * 0.8;
                match state.frame(angle) {
                    Ok(drawn) => {
                        if drawn {
                            self.frames.drawn(Instant::now());
                        }
                        if !self.frames.running() {
                            event_loop.exit();
                        } else if drawn {
                            state.window().request_redraw();
                        } else {
                            self.retry.schedule(Instant::now());
                        }
                    }
                    Err(error) => self.fail(event_loop, error),
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        if event_loop.exiting() {
            return;
        }
        let now = Instant::now();
        if self.retry.take_due(now) {
            state.window().request_redraw();
        }
        match self.frames.watch(now) {
            Ok(deadline) => {
                let wake = self.retry.wake(deadline);
                event_loop.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
            }
            Err(error) => self.fail(event_loop, error),
        }
    }
}

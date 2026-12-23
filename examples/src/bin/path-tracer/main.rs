//! Renders a fixed scene by path tracing on the GPU with the ray tracing of
//! `slango`, and writes the image to a PNG file.
//!
//! The scene is a closed room of 12 triangles, with a red wall on the left, a
//! green wall on the right, white walls elsewhere, and a square light in the
//! ceiling, and a blue sphere on the floor. The room is one bottom-level
//! acceleration structure, which the program builds and compacts. The sphere
//! is a second one of a single axis-aligned box, which an intersection entry
//! point turns into a sphere. A top-level structure holds one instance of
//! each. Every surface is diffuse, and a path ends at the light, on a miss,
//! or after four bounces.
//!
//! The program renders in one of two modes:
//!
//! - `pipeline` traces through a ray tracing pipeline. Its ray generation
//!   entry point traces every bounce of a path, a miss entry point returns
//!   black, the hit group of the room has a closest-hit entry point, the hit
//!   group of the sphere has an intersection and a closest-hit entry point,
//!   and a callable entry point evaluates the material of each hit.
//! - `query` traces the same paths in one compute kernel with ray queries,
//!   which intersects the sphere itself for each of its candidates.
//!
//! Both modes run through the typed bindings that `slango_macros::shader!`
//! generates from the Slang file while the example builds, so an entry point
//! or a parameter that the Rust code names wrongly, or leaves out, is a
//! compile error.
//!
//! Each dispatch adds one sample per pixel into a buffer that the program
//! keeps across the dispatches, so the image converges as the samples
//! accumulate. The random numbers of a pixel come from a hash of the pixel
//! and the index of its sample, so two runs on the same adapter write the
//! same file. After the last dispatch, the program reads the buffer, divides
//! each colour by its count of samples, maps it to 8-bit sRGB, and writes a
//! PNG file of 8-bit RGBA pixels. It needs no window. It prints the adapter
//! on standard error and one line about the file on standard output. On any
//! error, it prints the error and each error that caused it on standard
//! error and exits with a failure status.
//!
//! Run it from the root of the workspace:
//!
//! ```sh
//! cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin path-tracer -- --mode query
//! ```
//!
//! The program builds only with the feature `rhi` of the examples package,
//! because ray tracing exists only on the backend `rhi` of `slango`. Its
//! device needs acceleration structures, and ray tracing pipelines for the
//! mode `pipeline` or ray queries for the mode `query`. Without them, the
//! program fails with the error that `slango` returns.

#![expect(
    clippy::print_stdout,
    reason = "the example prints its usage and the line about the file on standard output"
)]
#![expect(
    clippy::print_stderr,
    reason = "the example prints the adapter and its errors on standard error"
)]

mod pixels;
#[path = "../../shared/report.rs"]
mod report;

use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slango::{
    Aabb, BlasGeometry, BlasOptions, Buffer, Device, DeviceOptions, Instance, Tlas, TlasOptions,
};

use crate::path_tracer::{
    Callable, ClosestHit, HitGroup, Intersection, Miss, RayGeneration, RayTracingArgs,
    RayTracingDesc, Shader, TraceQueriesArgs,
};
use crate::pixels::to_rgba8;
use crate::report::report;

const USAGE: &str = "\
Usage: path-tracer [OPTIONS]

Renders a room with a light and a sphere by path tracing on the GPU, and
writes the image to a PNG file.

Options:
      --width N      The width of the image in pixels [default: 256]
      --height N     The height of the image in pixels [default: 256]
      --samples N    The number of samples of each pixel [default: 64]
      --mode MODE    pipeline, which traces through a ray tracing pipeline,
                     or query, which traces with ray queries in a compute
                     kernel [default: pipeline]
      --output FILE  The path of the PNG file [default: path-tracer.png]
  -h, --help         Print this help
";

/// The typed bindings of the Slang file with the scene, both modes, and the
/// materials.
///
/// The shader reads the scene that `build_scene` and `room` build: the
/// identifier 0 of the instance of the room, the order of its faces, and the
/// radius of the sphere, which the program sets as the uniform
/// `sphereRadius`. Its callable data of 36 bytes is the payload size of the
/// pipeline.
mod path_tracer {
    slango_macros::shader!("../../../shaders/path-tracer.slang");
}

/// The radius of the sphere, which sizes its box and which the program sets
/// as the uniform `sphereRadius` of the shader for its intersection.
const SPHERE_RADIUS: f32 = 0.4;

/// The transform of the instance of the sphere, which rests on the floor in
/// front of the back wall.
const SPHERE_TRANSFORM: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, -0.6],
    [0.0, 0.0, 1.0, -0.3],
];

/// How the program traces its paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Through a ray tracing pipeline.
    Pipeline,
    /// With ray queries in a compute kernel.
    Query,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Pipeline => "pipeline",
            Self::Query => "query",
        }
    }
}

/// The arguments of the program.
#[derive(Debug)]
struct Args {
    width: u32,
    height: u32,
    samples: u32,
    mode: Mode,
    output: PathBuf,
    sphere: bool,
}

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
        print!("{USAGE}");
        return Ok(());
    };

    let file = File::create(&args.output).map_err(|error| cannot_write(&args.output, &error))?;
    if let Err(error) = render(&args).and_then(|rgba| write_png(file, &args, &rgba)) {
        if let Err(removal) = fs::remove_file(&args.output) {
            return Err(format!(
                "{error}, and cannot remove the partial file `{}`: {removal}",
                args.output.display()
            )
            .into());
        }
        return Err(error);
    }
    println!(
        "wrote {}: {} by {} pixels, {} samples, mode {}",
        args.output.display(),
        args.width,
        args.height,
        args.samples,
        args.mode.name()
    );
    Ok(())
}

/// Renders the scene of `args` on a new device and returns its 8-bit RGBA
/// pixels.
fn render(args: &Args) -> Result<Vec<u8>, Box<dyn Error>> {
    let device = Device::new(&DeviceOptions::default())?;
    eprintln!("running on {}", device.adapter_name());
    let shader = Shader::load(&device)?;
    let scene = build_scene(&device, args.sphere)?;
    let pixels = usize::try_from(u64::from(args.width) * u64::from(args.height))?;
    let accumulation = Buffer::<[f32; 4]>::zeroed(&device, pixels)?;
    match args.mode {
        Mode::Pipeline => trace_through_pipeline(&shader, &scene, &accumulation, args)?,
        Mode::Query => trace_with_queries(&shader, &scene, &accumulation, args)?,
    }
    Ok(to_rgba8(&accumulation.read()?))
}

/// Traces the samples of `args` through a ray tracing pipeline into
/// `accumulation`.
fn trace_through_pipeline(
    shader: &Shader,
    scene: &Tlas,
    accumulation: &Buffer<[f32; 4]>,
    args: &Args,
) -> slango::Result<()> {
    let pipeline = shader.ray_tracing_pipeline(&RayTracingDesc {
        ray_generation: &[RayGeneration::TracePaths],
        miss: &[Miss::MissBlack],
        callable: &[Callable::ShadeSurface],
        hit_groups: &[
            HitGroup {
                name: "room",
                closest_hit: Some(ClosestHit::RoomHit),
                intersection: None,
            },
            HitGroup {
                name: "sphere",
                closest_hit: Some(ClosestHit::SphereClosestHit),
                intersection: Some(Intersection::SphereIntersect),
            },
        ],
        max_payload_size: 36,
        max_attribute_size: 12,
        max_recursion: 1,
    })?;
    for sample_index in 0..args.samples {
        let trace = RayTracingArgs {
            scene,
            accumulation,
            width: args.width,
            height: args.height,
            sample_index,
            sphere_radius: SPHERE_RADIUS,
        };
        pipeline.trace(
            RayGeneration::TracePaths,
            &trace,
            [args.width, args.height, 1],
        )?;
    }
    Ok(())
}

/// Traces the samples of `args` with ray queries in a compute kernel into
/// `accumulation`.
fn trace_with_queries(
    shader: &Shader,
    scene: &Tlas,
    accumulation: &Buffer<[f32; 4]>,
    args: &Args,
) -> slango::Result<()> {
    let kernel = shader.trace_queries()?;
    for sample_index in 0..args.samples {
        let call = TraceQueriesArgs {
            scene,
            accumulation,
            width: args.width,
            height: args.height,
            sample_index,
            sphere_radius: SPHERE_RADIUS,
        };
        kernel.dispatch(&call, [args.width, args.height, 1])?;
    }
    Ok(())
}

/// Builds the top-level structure of the compacted room, at the offset 0 of
/// the hit groups, and of the sphere, at the offset 1, when `sphere` is
/// `true`.
fn build_scene(device: &Device, sphere: bool) -> Result<Tlas, Box<dyn Error>> {
    let corners = room();
    let room = device
        .build_blas(
            &[BlasGeometry::triangles(&corners)],
            &BlasOptions::default().with_allow_compaction(true),
        )?
        .compact()?;
    let boxes = [Aabb::new(
        [-SPHERE_RADIUS; 3],
        [SPHERE_RADIUS, SPHERE_RADIUS, SPHERE_RADIUS],
    )];
    let ball = device.build_blas(&[BlasGeometry::aabbs(&boxes)], &BlasOptions::default())?;
    let mut instances = vec![Instance::new(&room).with_id(0)];
    if sphere {
        instances.push(
            Instance::new(&ball)
                .with_transform(SPHERE_TRANSFORM)
                .with_id(1)
                .with_hit_group_offset(1),
        );
    }
    Ok(device.build_tlas(&instances, &TlasOptions::default())?)
}

/// Returns the 12 triangles of the room from -1 to 1 on each axis, two for
/// each face, in the order of the faces that the shader reads from the index
/// of a primitive: the floor, the ceiling, the back, the front, the left, and
/// the right.
fn room() -> Vec<[f32; 3]> {
    let faces = [
        [
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, -1.0],
            [1.0, -1.0, 1.0],
            [-1.0, -1.0, 1.0],
        ],
        [
            [-1.0, 1.0, -1.0],
            [-1.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, -1.0],
        ],
        [
            [-1.0, -1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [1.0, 1.0, -1.0],
            [1.0, -1.0, -1.0],
        ],
        [
            [-1.0, -1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
        ],
        [
            [-1.0, -1.0, -1.0],
            [-1.0, -1.0, 1.0],
            [-1.0, 1.0, 1.0],
            [-1.0, 1.0, -1.0],
        ],
        [
            [1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [1.0, 1.0, 1.0],
            [1.0, -1.0, 1.0],
        ],
    ];
    faces
        .iter()
        .flat_map(|[a, b, c, d]| [*a, *b, *c, *a, *c, *d])
        .collect()
}

/// Writes `rgba`, the 8-bit RGBA pixels of the image of `args`, as a PNG
/// file to `file`, which the program created at `args.output`.
fn write_png(file: File, args: &Args, rgba: &[u8]) -> Result<(), Box<dyn Error>> {
    let failure = |error: &dyn Error| cannot_write(&args.output, error);
    let mut encoder = png::Encoder::new(BufWriter::new(file), args.width, args.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| failure(&error))?;
    writer
        .write_image_data(rgba)
        .map_err(|error| failure(&error))?;
    writer.finish().map_err(|error| failure(&error))?;
    Ok(())
}

/// Returns the message of a failure to write the PNG file at `path`.
fn cannot_write(path: &Path, error: &dyn Error) -> String {
    format!("cannot write `{}`: {error}", path.display())
}

/// Parses the arguments after the program name, and returns `None` for
/// `-h` or `--help`.
fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Args>, Box<dyn Error>> {
    let mut parsed = Args {
        width: 256,
        height: 256,
        samples: 64,
        mode: Mode::Pipeline,
        output: PathBuf::from("path-tracer.png"),
        sphere: true,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--width") => parsed.width = positive("--width", args.next())?,
            Some("--height") => parsed.height = positive("--height", args.next())?,
            Some("--samples") => parsed.samples = positive("--samples", args.next())?,
            Some("--mode") => {
                parsed.mode = match args.next().as_ref().and_then(|mode| mode.to_str()) {
                    Some("pipeline") => Mode::Pipeline,
                    Some("query") => Mode::Query,
                    _ => return Err("--mode needs pipeline or query".into()),
                };
            }
            Some("--output") => {
                parsed.output = PathBuf::from(args.next().ok_or("--output needs a path")?);
            }
            Some("--no-sphere") => parsed.sphere = false,
            _ => {
                return Err(
                    format!("unknown argument `{}`, see --help", arg.to_string_lossy()).into(),
                );
            }
        }
    }
    Ok(Some(parsed))
}

/// Reads the value of the option `name` as a whole number above zero.
fn positive(name: &str, value: Option<OsString>) -> Result<u32, Box<dyn Error>> {
    let value = value.ok_or_else(|| format!("{name} needs a number"))?;
    let value = value.to_str().and_then(|value| value.parse::<u32>().ok());
    match value {
        None => Err(format!("{name} needs a whole number").into()),
        Some(0) => Err(format!("{name} needs a number above zero").into()),
        Some(value) => Ok(value),
    }
}

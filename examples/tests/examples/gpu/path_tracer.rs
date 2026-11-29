//! The test of the example `path-tracer`, which runs the built program at 32
//! by 32 pixels with 4 samples in both modes and checks probes of the PNG
//! files that it writes. Each probe is the mean colour of the 3 by 3 pixels
//! around its centre, because a single pixel of 4 samples of a path tracer
//! is often black. The test takes its device through `ray_tracing_device`
//! and skips, with one line, on a device without the features that both
//! modes need.

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use crate::common::{RayTracingFeature, ray_tracing_device, run};

const BIN: &str = env!("CARGO_BIN_EXE_path-tracer");

/// The width and the height of each image.
const SIZE: u32 = 32;

/// The probe of the light in the ceiling, which the camera sees directly.
const LIGHT: Probe = Probe { x: 16, y: 2 };

/// The probes of the back wall, the red wall, the green wall, and the floor
/// beside the sphere.
const WALLS: [Probe; 4] = [
    Probe { x: 16, y: 14 },
    Probe { x: 2, y: 16 },
    Probe { x: 29, y: 16 },
    Probe { x: 4, y: 30 },
];

/// The probe of the centre of the sphere, which sees the back wall in a
/// render without the sphere.
const SPHERE: Probe = Probe { x: 16, y: 25 };

/// The largest difference of a channel of a probe between the two modes,
/// whose arithmetic can differ in its last bits.
const TOLERANCE: f64 = 2.0;

/// The centre of a probe, whose 3 by 3 pixels lie inside the image.
#[derive(Clone, Copy, Debug)]
struct Probe {
    x: u32,
    y: u32,
}

/// The bytes of a PNG file that the program wrote and its decoded pixels.
struct Render {
    bytes: Vec<u8>,
    rgba: Vec<u8>,
}

impl Render {
    /// Runs the program in `mode` with the extra arguments `extra` into the
    /// file `name` of the scratch directory, and decodes the file.
    fn new(mode: &str, name: &str, extra: &[&str]) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("path-tracer");
        fs::create_dir_all(&dir).expect("the scratch directory is created");
        let path = dir.join(format!("{name}.png"));
        let size = SIZE.to_string();
        let mut args: Vec<OsString> = [
            "--width",
            &size,
            "--height",
            &size,
            "--samples",
            "4",
            "--mode",
            mode,
        ]
        .iter()
        .chain(extra)
        .map(OsString::from)
        .collect();
        args.extend([OsString::from("--output"), path.clone().into_os_string()]);
        let output = run(BIN, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{}: {stderr}", output.status);
        assert!(stderr.starts_with("running on "), "{stderr}");

        let bytes = fs::read(&path).expect("the program writes the PNG file");
        let mut reader = png::Decoder::new(Cursor::new(&bytes))
            .read_info()
            .expect("the file decodes as a PNG");
        let info = reader.info();
        assert_eq!((info.width, info.height), (SIZE, SIZE));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        let mut rgba = vec![0; reader.output_buffer_size().expect("the image has a size")];
        reader
            .next_frame(&mut rgba)
            .expect("the pixels of the file decode");
        Self { bytes, rgba }
    }

    /// Returns the mean red, green, and blue of the 3 by 3 pixels of `probe`.
    fn mean(&self, probe: Probe) -> [f64; 3] {
        let mut sums = [0_u32; 3];
        for y in probe.y - 1..=probe.y + 1 {
            for x in probe.x - 1..=probe.x + 1 {
                let index = usize::try_from((y * SIZE + x) * 4).expect("a small index");
                for (sum, byte) in sums.iter_mut().zip(&self.rgba[index..index + 3]) {
                    *sum += u32::from(*byte);
                }
            }
        }
        sums.map(|sum| f64::from(sum) / 9.0)
    }

    /// Returns the sum of the mean colour channels of `probe`.
    fn brightness(&self, probe: Probe) -> f64 {
        self.mean(probe).iter().sum()
    }
}

/// Returns whether every channel of `a` and `b` differs by at most
/// [`TOLERANCE`].
fn agree(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= TOLERANCE)
}

/// Runs the program twice in `mode` and once without the sphere, checks the
/// probes of the first render and that the second writes the same bytes,
/// and returns the first.
fn checked_render(mode: &str) -> Render {
    let render = Render::new(mode, mode, &[]);
    for probe in WALLS.into_iter().chain([LIGHT, SPHERE]) {
        println!(
            "{mode}: the probe {probe:?} has the mean {:?}",
            render.mean(probe)
        );
    }
    let light = render.brightness(LIGHT);
    for wall in WALLS {
        assert!(
            light > render.brightness(wall),
            "{mode}: the light {:?} is not brighter than the wall at {wall:?}, {:?}",
            render.mean(LIGHT),
            render.mean(wall)
        );
    }
    let without = Render::new(mode, &format!("{mode}-no-sphere"), &["--no-sphere"]);
    let (sphere, wall) = (render.mean(SPHERE), without.mean(SPHERE));
    assert!(
        !agree(sphere, wall),
        "{mode}: the sphere {sphere:?} looks like the wall behind it, {wall:?}"
    );
    let again = Render::new(mode, &format!("{mode}-again"), &[]);
    assert!(
        render.bytes == again.bytes,
        "{mode}: a second run wrote other bytes"
    );
    render
}

#[test]
fn the_path_tracer_removes_its_file_when_the_render_fails() {
    let test = "the_path_tracer_removes_its_file_when_the_render_fails";
    if ray_tracing_device(test, &[RayTracingFeature::AccelerationStructures]).is_none() {
        return;
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("path-tracer");
    fs::create_dir_all(&dir).expect("the scratch directory is created");
    let output = dir.join("too-large.png");
    let size = "100000";
    let args = [
        OsString::from("--width"),
        OsString::from(size),
        OsString::from("--height"),
        OsString::from(size),
        OsString::from("--output"),
        output.clone().into_os_string(),
    ];
    let result = run(BIN, &args);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert!(stderr.starts_with("running on "), "{stderr}");
    assert!(!output.exists(), "the partial file stays: {stderr}");
}

#[test]
fn the_path_tracer_renders_the_same_scene_through_a_pipeline_and_with_ray_queries() {
    let test = "the_path_tracer_renders_the_same_scene_through_a_pipeline_and_with_ray_queries";
    if ray_tracing_device(
        test,
        &[
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::Pipelines,
            RayTracingFeature::RayQueries,
        ],
    )
    .is_none()
    {
        return;
    }
    let pipeline = checked_render("pipeline");
    let query = checked_render("query");
    for probe in WALLS.into_iter().chain([LIGHT, SPHERE]) {
        let (a, b) = (pipeline.mean(probe), query.mean(probe));
        assert!(
            agree(a, b),
            "the modes differ at {probe:?}: {a:?} through a pipeline, {b:?} with ray queries"
        );
    }
}

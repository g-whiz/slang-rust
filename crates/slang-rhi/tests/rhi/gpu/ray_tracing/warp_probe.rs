//! A probe of updates of compacted acceleration structures, which prints one
//! line for each combination and fails at its end when any ray was wrong.

use slang_rhi::{
    AccelerationStructure, AccelerationStructureKind, Buffer, Build, BuildFlags, BuildInputs,
    BuildMode, ComputePipeline, CopyMode, Device, GeometryFlags, Instance, InstanceBuffer, Queue,
    TriangleGeometry,
};

use super::{TRIANGLE, create, input_buffer, scratch, setup, trace, translation};
use crate::common::submit;

/// The distance between two instances along the x axis.
const SPACING: f32 = 20.0;

const FLAGS: BuildFlags = BuildFlags::ALLOW_UPDATE.union(BuildFlags::ALLOW_COMPACTION);

/// How the source of the first update came to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Built,
    Compacted,
    Cloned,
    CompactedInFullSize,
}

const SOURCES: [Source; 4] = [
    Source::Built,
    Source::Compacted,
    Source::Cloned,
    Source::CompactedInFullSize,
];

/// Where an update writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    InPlace,
    OtherOfSourceSize,
    OtherOfFullSize,
}

const TARGETS: [Target; 3] = [
    Target::InPlace,
    Target::OtherOfSourceSize,
    Target::OtherOfFullSize,
];

/// What changes under a top-level structure before its update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Below {
    Nothing,
    InstanceMoves,
    BottomRebuilt,
    BottomUpdated,
    CompactedBottomUpdated,
}

struct Probe {
    device: Device,
    queue: Queue,
    kernel: ComputePipeline,
    wrong: usize,
    lines: usize,
}

/// A structure with what its updates need.
struct Level {
    kind: AccelerationStructureKind,
    current: AccelerationStructure,
    full: u64,
    update_scratch: Buffer,
    build_scratch: Buffer,
}

impl Probe {
    /// Builds a structure of `inputs` and turns it into `source`.
    fn level(
        &self,
        inputs: BuildInputs<'_>,
        kind: AccelerationStructureKind,
        source: Source,
    ) -> Level {
        let (built, sizes, build_scratch) = create(&self.device, &inputs, kind, FLAGS);
        let query = self.device.create_compacted_size_query().expect("a query");
        submit(&self.queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &Build::new(&built, inputs, &build_scratch)
                        .with_flags(FLAGS)
                        .with_compacted_size_query(&query),
                )
                .expect("the build records");
        });
        let full = sizes.structure_size();
        let compact = query.read().expect("the query reads").expect("a size");
        let copy = match source {
            Source::Built => None,
            Source::Compacted => Some((compact, CopyMode::Compact)),
            Source::Cloned => Some((full, CopyMode::Clone)),
            Source::CompactedInFullSize => Some((full, CopyMode::Compact)),
        };
        let current = match copy {
            None => built,
            Some((size, mode)) => {
                let copy = self.structure(kind, size);
                submit(&self.queue, |encoder| {
                    encoder
                        .copy_acceleration_structure(&copy, &built, mode)
                        .expect("the copy records");
                });
                copy
            }
        };
        Level {
            kind,
            current,
            full,
            update_scratch: scratch(&self.device, sizes.update_scratch_size()),
            build_scratch,
        }
    }

    fn structure(&self, kind: AccelerationStructureKind, size: u64) -> AccelerationStructure {
        self.device
            .create_acceleration_structure(kind, size, FLAGS)
            .expect("a structure")
    }

    /// Updates `level` with `inputs`, and makes the destination current.
    fn update(&self, level: &mut Level, inputs: BuildInputs<'_>, target: Target, big: bool) {
        let other = match target {
            Target::InPlace => None,
            Target::OtherOfSourceSize => Some(self.structure(level.kind, level.current.size())),
            Target::OtherOfFullSize => Some(self.structure(level.kind, level.full)),
        };
        let scratch = if big {
            &level.build_scratch
        } else {
            &level.update_scratch
        };
        submit(&self.queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &Build::new(other.as_ref().unwrap_or(&level.current), inputs, scratch)
                        .with_flags(FLAGS)
                        .with_mode(BuildMode::Update {
                            source: &level.current,
                        }),
                )
                .expect("the update records");
        });
        if let Some(other) = other {
            level.current = other;
        }
    }

    fn rebuild(&self, level: &Level, inputs: BuildInputs<'_>) {
        submit(&self.queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &Build::new(&level.current, inputs, &level.build_scratch).with_flags(FLAGS),
                )
                .expect("the build records");
        });
    }

    /// Traces two rays at each of three rows of the column and returns a mark
    /// for each: `#` for a hit and `.` for a miss.
    fn marks(&self, top: &AccelerationStructure, rows: &[u16], count: u16) -> String {
        let origins: Vec<[f32; 3]> = (0..count)
            .flat_map(|instance| {
                let x = 0.25 + SPACING * f32::from(instance);
                rows.iter().flat_map(move |row| {
                    let y = 0.25 + 2.0 * f32::from(*row);
                    [[x, y, -1.0], [x + 4.0, y, -1.0]]
                })
            })
            .collect();
        trace(&self.device, &self.kernel, top, &origins, 0xFF)
            .iter()
            .map(|hit| if hit[0] > 0.5 { '#' } else { '.' })
            .collect()
    }

    /// Prints one line of `marks`, one entry for each step, against the
    /// places at which each step expects the triangles.
    fn report(&mut self, name: &str, steps: &[(usize, String)], sizes: &str) {
        let mut good = true;
        let mut text = String::new();
        for (place, marks) in steps {
            let wanted = ["#.", ".#"][*place].repeat(marks.len() / 2);
            good &= *marks == wanted;
            text.push_str(&format!(" {marks}(want {wanted})"));
        }
        self.lines += 1;
        if !good {
            self.wrong += 1;
        }
        let verdict = if good { "ok   " } else { "WRONG" };
        println!("PROBE {verdict} {name}:{text} {sizes}");
    }

    /// Updates a bottom-level structure and traces it through a top-level
    /// structure that is built from nothing after each step.
    fn bottom(&mut self, count: u16, source: Source, target: Target, moves: bool, big: bool) {
        let vertices = columns(&self.device, count);
        let rows = &rows(count);
        let kind = AccelerationStructureKind::BottomLevel;
        let geometry = opaque(&vertices[0]);
        let mut bottom = self.level(BuildInputs::Triangles(&geometry), kind, source);
        let first = bottom.current.size();
        let mut steps = vec![(0, self.marks(&self.fresh_top(&bottom.current), rows, 1))];
        for step in 1..=2 {
            let place = if moves { step % 2 } else { 0 };
            let geometry = opaque(&vertices[place]);
            self.update(&mut bottom, BuildInputs::Triangles(&geometry), target, big);
            steps.push((place, self.marks(&self.fresh_top(&bottom.current), rows, 1)));
        }
        let sizes = format!("[source {first}, full {}]", bottom.full);
        let name = format!(
            "BOTTOM triangles={count} source={source:?} target={target:?} data={} scratch={}",
            if moves { "moved" } else { "same" },
            if big { "build" } else { "update" }
        );
        self.report(&name, &steps, &sizes);
    }

    fn fresh_top(&self, bottom: &AccelerationStructure) -> AccelerationStructure {
        let buffer = instance(&self.device, bottom, 0.0, 1);
        self.level(
            instances_of(&buffer),
            AccelerationStructureKind::TopLevel,
            Source::Built,
        )
        .current
    }

    /// Updates a top-level structure after a change of what it names.
    fn top(&mut self, instances: u16, source: Source, target: Target, below: Below, big: bool) {
        let count = 128;
        let vertices = columns(&self.device, count);
        let rows = &rows(count);
        let geometry = opaque(&vertices[0]);
        let bottom_source = if below == Below::CompactedBottomUpdated {
            Source::Compacted
        } else {
            Source::Built
        };
        let mut bottom = self.level(
            BuildInputs::Triangles(&geometry),
            AccelerationStructureKind::BottomLevel,
            bottom_source,
        );
        let buffer = instance(&self.device, &bottom.current, 0.0, instances);
        let mut top = self.level(
            instances_of(&buffer),
            AccelerationStructureKind::TopLevel,
            source,
        );
        let first = top.current.size();
        let mut steps = vec![(0, self.marks(&top.current, rows, instances))];
        for step in 1..=2 {
            let place = if below == Below::Nothing { 0 } else { step % 2 };
            let geometry = opaque(&vertices[place]);
            let inputs = BuildInputs::Triangles(&geometry);
            let mut x = 0.0;
            match below {
                Below::Nothing => {}
                Below::InstanceMoves => x = [0.0, 4.0][place],
                Below::BottomRebuilt => self.rebuild(&bottom, inputs),
                Below::BottomUpdated | Below::CompactedBottomUpdated => {
                    self.update(&mut bottom, inputs, Target::InPlace, false);
                }
            }
            let buffer = instance(&self.device, &bottom.current, x, instances);
            self.update(&mut top, instances_of(&buffer), target, big);
            steps.push((place, self.marks(&top.current, rows, instances)));
        }
        let sizes = format!("[source {first}, full {}]", top.full);
        let name = format!(
            "TOP instances={instances} source={source:?} target={target:?} below={below:?} scratch={}",
            if big { "build" } else { "update" }
        );
        self.report(&name, &steps, &sizes);
    }

    fn finish(&self) {
        println!("PROBE total: {} wrong of {}", self.wrong, self.lines);
        assert_eq!(self.wrong, 0, "wrong lines of {}", self.lines);
    }
}

/// The first, the middle, and the last row of a column of `count` triangles.
fn rows(count: u16) -> [u16; 3] {
    [0, count / 2, count - 1]
}

fn columns(device: &Device, count: u16) -> [Buffer; 2] {
    [0.0, 4.0].map(|x| {
        let corners: Vec<f32> = (0..count)
            .flat_map(|row| {
                let y = 2.0 * f32::from(row);
                TRIANGLE
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(move |corner| [corner[0] + x, corner[1] + y, corner[2]])
            })
            .collect();
        input_buffer(device, &corners)
    })
}

fn opaque(vertices: &Buffer) -> [TriangleGeometry<'_>; 1] {
    let count = u32::try_from(vertices.size() / 12).expect("a small count");
    [TriangleGeometry::new(vertices, count).with_flags(GeometryFlags::OPAQUE)]
}

fn instance(device: &Device, bottom: &AccelerationStructure, x: f32, count: u16) -> InstanceBuffer {
    let instances: Vec<_> = (0..count)
        .map(|index| Instance::new(bottom, translation(x + SPACING * f32::from(index))).with_id(1))
        .collect();
    device
        .create_instance_buffer(&instances)
        .expect("an instance buffer")
}

fn instances_of(buffer: &InstanceBuffer) -> BuildInputs<'_> {
    BuildInputs::Instances {
        buffer,
        count: buffer.count(),
    }
}

fn probe(test: &str) -> Probe {
    let (device, queue, _messages, kernel) = setup(test).expect("the device traces rays");
    Probe {
        device,
        queue,
        kernel,
        wrong: 0,
        lines: 0,
    }
}

#[test]
fn bottom_level() {
    let mut probe = probe("bottom_level");
    for count in [1, 2, 8, 128] {
        for source in SOURCES {
            for target in TARGETS {
                for moves in [false, true] {
                    for big in [false, true] {
                        probe.bottom(count, source, target, moves, big);
                    }
                }
            }
        }
    }
    probe.finish();
}

#[test]
fn top_level() {
    let mut probe = probe("top_level");
    for source in SOURCES {
        for target in TARGETS {
            for below in [
                Below::Nothing,
                Below::InstanceMoves,
                Below::BottomRebuilt,
                Below::BottomUpdated,
                Below::CompactedBottomUpdated,
            ] {
                for big in [false, true] {
                    for instances in [1, 2, 4] {
                        probe.top(instances, source, target, below, big);
                    }
                }
            }
        }
    }
    probe.finish();
}

/// Turns the debug layer of the graphics API on and repeats the cases that
/// differ in the source only.
#[test]
#[expect(unsafe_code, reason = "the probe turns the debug layer on")]
fn debug_layer() {
    // SAFETY: the function takes no argument and returns the process-wide
    // instance, which lives until the process exits, and no device exists yet.
    unsafe {
        let instance = slang_rhi_sys::rhiGetInstance();
        slang_rhi_sys::IRHI::enableDebugLayers(instance);
    }
    let mut probe = probe("debug_layer");
    for source in SOURCES {
        for target in TARGETS {
            println!("PROBE next: 2 triangles, then 2 instances, {source:?} {target:?}");
            eprintln!("PROBE next: 2 triangles, then 2 instances, {source:?} {target:?}");
            probe.bottom(2, source, target, false, true);
            probe.top(2, source, target, Below::Nothing, true);
        }
    }
    probe.finish();
}

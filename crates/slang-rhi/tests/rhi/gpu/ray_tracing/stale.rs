//! The tests of command buffers that read an acceleration structure and that
//! a program submits after another command buffer has changed the structure,
//! or a bottom-level structure that it names, and the tests of frames that
//! change such structures, compacted ones included.
//!
//! The functions whose names start with `check_` take the way to trace as an
//! argument, and the tests of OptiX call them as well.

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputProceduralPrimitives, AccelerationStructureBuildInputTriangles,
    AccelerationStructureBuildInputs, AccelerationStructureBuildMode,
    AccelerationStructureCopyMode, AccelerationStructureGeometryFlags, AccelerationStructureKind,
    Buffer, CommandBuffer, CommandEncoder, CommandQueue, Device, ErrorKind, InstanceBuffer,
    Operation,
};

use super::{
    BOX, MISS, TRIANGLE, assert_hits, assert_refused, build_top, create, input_buffer,
    one_instance, scratch, set_trace, setup, submit_build, trace, triangle, triangle_hit,
};
use crate::common::{bytes, float_buffer, read, record, record_run, shader_buffer, submit};

/// Asserts that the submission of `commands` to `queue` is refused with a
/// text that holds `reason`.
fn assert_submit_refused(queue: &CommandQueue, commands: CommandBuffer, reason: &str) {
    let error = assert_refused(
        queue.submit([commands]),
        ErrorKind::InvalidArgument,
        Operation::Submit,
        reason,
    );
    assert!(error.to_string().contains(reason), "{error}");
}

/// The reason of the refusal of an update or a copy whose source changed.
const STALE: &str = "built, updated, or copied into after the command was recorded";

/// The reason of the refusal of a bound top-level structure that names a
/// changed bottom-level structure.
const STALE_TOP: &str =
    "a top-level acceleration structure that is bound or in an attached resource table is stale";

/// The reason of the refusal of an instance buffer whose handles are old.
const OLD_HANDLE: &str = "an instance buffer holds the handle";

/// Records a trace of one ray along +z from each of the two origins of the
/// first buffer against the structure, and writes six values for each ray
/// into the second, of which the first is 1 for a hit of a triangle.
pub(crate) type RecordTrace<'a> =
    &'a dyn Fn(&mut CommandEncoder, (&Buffer, &Buffer), &AccelerationStructure);

/// A command that changes a bottom-level structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Update,
    Rebuild,
    Copy,
}

/// The flags of every structure of a [`Moving`].
const FLAGS: AccelerationStructureBuildFlags = AccelerationStructureBuildFlags::ALLOW_UPDATE
    .union(AccelerationStructureBuildFlags::ALLOW_COMPACTION);

/// By the place of the triangle of a [`Moving`], whether each ray hits it.
const PLACES: [[bool; 2]; 2] = [[true, false], [false, true]];

/// A bottom-level structure whose first triangle moves between two places,
/// each of which one ray hits, and a top-level structure of one instance of
/// it. Both are built with the triangle at the first place. It is the one
/// triangle of [`Moving::new`] and the lowest of the column of
/// [`Moving::compacted`].
struct Moving<'a> {
    device: &'a Device,
    queue: CommandQueue,
    vertices: [Buffer; 2],
    bottom: AccelerationStructure,
    bottom_scratch: Buffer,
    top: AccelerationStructure,
    top_scratch: Buffer,
    origins: Buffer,
    results: Buffer,
    record_trace: RecordTrace<'a>,
}

impl<'a> Moving<'a> {
    /// Builds both structures, and returns them with the instance buffer of
    /// the top-level structure.
    fn new(device: &'a Device, record_trace: RecordTrace<'a>) -> (Self, InstanceBuffer) {
        let queue = device.queue().expect("the device has a queue");
        let vertices = [0.0, 4.0].map(|x| input_buffer(device, &column(x, 1)));
        let (bottom, bottom_scratch) = triangle_at(device, &queue, &vertices[0]);
        let instances = one_instance(device, &bottom, 1);
        let inputs = AccelerationStructureBuildInputs::Instances {
            buffer: &instances,
            count: 1,
        };
        let kind = AccelerationStructureKind::TopLevel;
        let (top, _sizes, top_scratch) = submit_build(device, &queue, inputs, kind, FLAGS);
        queue.wait_on_host().expect("the queue finishes the build");
        let bottom = (bottom, bottom_scratch);
        let top = (top, top_scratch);
        let moving = Self::of(device, record_trace, (queue, vertices), bottom, top);
        (moving, instances)
    }

    /// Builds a bottom-level structure of a column of triangles and a
    /// top-level structure of its compacted copy, and returns the compacted
    /// copies of both as [`Moving::new`] returns its structures.
    ///
    /// The column has 128 triangles, so that its compacted copy is smaller
    /// than its build on an NVIDIA adapter. On Windows it has one, because
    /// WARP, the software adapter of Direct3D 12, loses geometry of a
    /// structure with several triangles or instances when the structure is
    /// updated after a copy. The compacted copy of one triangle is smaller
    /// than its build there as well.
    fn compacted(device: &'a Device, record_trace: RecordTrace<'a>) -> (Self, InstanceBuffer) {
        let queue = device.queue().expect("the device has a queue");
        let count = if cfg!(windows) { 1 } else { 128 };
        let vertices = [0.0, 4.0].map(|x| input_buffer(device, &column(x, count)));
        let geometry = opaque(&vertices[0]);
        let kind = AccelerationStructureKind::BottomLevel;
        let bottom = compacted(
            device,
            &queue,
            AccelerationStructureBuildInputs::Triangles(&geometry),
            kind,
        );
        let instances = one_instance(device, &bottom.0, 1);
        let inputs = AccelerationStructureBuildInputs::Instances {
            buffer: &instances,
            count: 1,
        };
        let kind = AccelerationStructureKind::TopLevel;
        let top = compacted(device, &queue, inputs, kind);
        let moving = Self::of(device, record_trace, (queue, vertices), bottom, top);
        (moving, instances)
    }

    /// Returns the two structures, each with its scratch buffer, with the
    /// buffers of a trace.
    fn of(
        device: &'a Device,
        record_trace: RecordTrace<'a>,
        (queue, vertices): (CommandQueue, [Buffer; 2]),
        (bottom, bottom_scratch): (AccelerationStructure, Buffer),
        (top, top_scratch): (AccelerationStructure, Buffer),
    ) -> Self {
        Self {
            device,
            queue,
            vertices,
            bottom,
            bottom_scratch,
            top,
            top_scratch,
            origins: shader_buffer(device, &bytes(&[0.25, 0.25, -1.0, 4.25, 0.25, -1.0])),
            results: float_buffer(device, &[7.0; 12]),
            record_trace,
        }
    }

    /// Records a build of the bottom-level structure with the triangle at
    /// `place`, or its update in place.
    fn build_bottom(&self, encoder: &mut CommandEncoder, place: usize, update: bool) {
        let geometry = opaque(&self.vertices[place]);
        let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
        record_build(encoder, &self.bottom, inputs, &self.bottom_scratch, update);
    }

    /// Records a build of the top-level structure over `instances`, or its
    /// update in place.
    fn build_top(&self, encoder: &mut CommandEncoder, instances: &InstanceBuffer, update: bool) {
        let inputs = AccelerationStructureBuildInputs::Instances {
            buffer: instances,
            count: 1,
        };
        record_build(encoder, &self.top, inputs, &self.top_scratch, update);
    }

    /// Moves the triangle to the second place with `change` and waits.
    fn change(&self, change: Change) {
        if change == Change::Copy {
            let (source, _scratch) = triangle_at(self.device, &self.queue, &self.vertices[1]);
            submit(&self.queue, |encoder| {
                encoder
                    .copy_acceleration_structure(
                        &self.bottom,
                        &source,
                        AccelerationStructureCopyMode::Clone,
                    )
                    .expect("the copy records");
            });
        } else {
            submit(&self.queue, |encoder| {
                self.build_bottom(encoder, 1, change == Change::Update);
            });
        }
    }

    /// Records a trace against `structure`.
    fn trace(&self, encoder: &mut CommandEncoder, structure: &AccelerationStructure) {
        (self.record_trace)(encoder, (&self.origins, &self.results), structure);
    }

    /// Returns the recording of a trace against `structure`.
    fn trace_of(&self, structure: &AccelerationStructure) -> CommandBuffer {
        record(&self.queue, |encoder| self.trace(encoder, structure))
    }

    /// Waits and asserts that the last trace found the triangle at `place`.
    fn assert_at(&self, place: usize, what: &str) {
        self.queue
            .wait_on_host()
            .expect("the queue finishes the work");
        let results = read(self.device, &self.results);
        let hits = [0, 6].map(|first| results[first].to_bits() == 1.0_f32.to_bits());
        assert_eq!(hits, PLACES[place], "{what}: {results:?}");
    }
}

/// Returns the corners of `count` copies of [`TRIANGLE`] at `x`, each 2 above
/// the one before it along the y axis, so that the rays of a [`Moving`] reach
/// the first one only.
fn column(x: f32, count: u16) -> Vec<f32> {
    (0..count)
        .flat_map(|row| {
            let y = 2.0 * f32::from(row);
            TRIANGLE
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(move |corner| [corner[0] + x, corner[1] + y, corner[2]])
        })
        .collect()
}

/// Returns the geometry of the opaque triangles of `vertices`.
fn opaque(vertices: &Buffer) -> [AccelerationStructureBuildInputTriangles<'_>; 1] {
    let count = u32::try_from(vertices.size() / 12).expect("a small count");
    [
        AccelerationStructureBuildInputTriangles::new(vertices, count)
            .with_flags(AccelerationStructureGeometryFlags::OPAQUE),
    ]
}

/// Builds a structure of `inputs` with [`FLAGS`], and returns its compacted
/// copy with a scratch buffer for updates of it.
fn compacted(
    device: &Device,
    queue: &CommandQueue,
    inputs: AccelerationStructureBuildInputs<'_>,
    kind: AccelerationStructureKind,
) -> (AccelerationStructure, Buffer) {
    let (source, sizes, build_scratch) = create(device, &inputs, kind, FLAGS);
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    submit(queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(&source, inputs, &build_scratch)
                    .with_flags(FLAGS)
                    .with_compacted_size_query(&query),
            )
            .expect("the build records");
    });
    let size = query
        .read()
        .expect("the query reads")
        .expect("the device has run the build");
    let compact = device
        .create_acceleration_structure(kind, size, FLAGS)
        .expect("slang-rhi creates the structure");
    submit(queue, |encoder| {
        encoder
            .copy_acceleration_structure(&compact, &source, AccelerationStructureCopyMode::Compact)
            .expect("the copy records");
    });
    println!(
        "{kind:?}: {size} of {} bytes",
        sizes.acceleration_structure_size()
    );
    (compact, scratch(device, sizes.update_scratch_size()))
}

/// Builds a structure of the triangle of `vertices` with [`FLAGS`], waits,
/// and returns it with its scratch buffer.
fn triangle_at(
    device: &Device,
    queue: &CommandQueue,
    vertices: &Buffer,
) -> (AccelerationStructure, Buffer) {
    let geometry = opaque(vertices);
    let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    let kind = AccelerationStructureKind::BottomLevel;
    let (structure, _sizes, scratch) = submit_build(device, queue, inputs, kind, FLAGS);
    queue.wait_on_host().expect("the queue finishes the build");
    (structure, scratch)
}

/// Records a build of `structure` with [`FLAGS`], or its update in place and
/// a global barrier after it.
fn record_build(
    encoder: &mut CommandEncoder,
    structure: &AccelerationStructure,
    inputs: AccelerationStructureBuildInputs<'_>,
    scratch: &Buffer,
    update: bool,
) {
    let mut build =
        AccelerationStructureBuildDesc::new(structure, inputs, scratch).with_flags(FLAGS);
    if update {
        build = build.with_mode(AccelerationStructureBuildMode::Update { source: structure });
    }
    encoder
        .build_acceleration_structure(&build)
        .expect("the build records");
    if update {
        encoder.global_barrier();
    }
}

/// Checks that a trace of a top-level structure, and of a copy of it, is
/// refused after each change of its bottom-level structure, until the
/// top-level structure is updated or built again.
pub(crate) fn check_a_changed_bottom_level_structure(
    device: &Device,
    record_trace: RecordTrace<'_>,
) {
    for change in [Change::Update, Change::Rebuild, Change::Copy] {
        let (moving, _instances) = Moving::new(device, record_trace);
        let (queue, top) = (&moving.queue, &moving.top);
        let copy = device
            .create_acceleration_structure(top.kind(), top.size(), FLAGS)
            .expect("slang-rhi creates the structure");
        let recorded_before = moving.trace_of(top);
        moving.change(change);
        assert_submit_refused(queue, recorded_before, STALE_TOP);
        assert_submit_refused(queue, moving.trace_of(top), STALE_TOP);
        submit(queue, |encoder| {
            encoder
                .copy_acceleration_structure(&copy, top, AccelerationStructureCopyMode::Clone)
                .expect("the copy of a stale structure records");
        });
        assert_submit_refused(queue, moving.trace_of(&copy), STALE_TOP);

        let instances = one_instance(device, &moving.bottom, 1);
        submit(queue, |encoder| {
            moving.build_top(encoder, &instances, change == Change::Update);
        });
        queue
            .submit([moving.trace_of(top)])
            .expect("the top-level structure is up to date");
        moving.assert_at(1, &format!("{change:?}"));
        assert_submit_refused(queue, moving.trace_of(&copy), STALE_TOP);
    }
}

/// Checks a build of the top-level structure from an instance buffer that is
/// older than a change of its bottom-level structure. Such a build is refused
/// after a build of that structure and a copy into it when the instance
/// buffer holds `handles`.
pub(crate) fn check_an_old_instance_buffer(
    device: &Device,
    record_trace: RecordTrace<'_>,
    handles: bool,
) {
    for change in [Change::Update, Change::Rebuild, Change::Copy] {
        let (moving, instances) = Moving::new(device, record_trace);
        moving.change(change);
        let build = record(&moving.queue, |encoder| {
            moving.build_top(encoder, &instances, false);
        });
        if handles && change != Change::Update {
            assert_submit_refused(&moving.queue, build, OLD_HANDLE);
        } else {
            moving
                .queue
                .submit([build, moving.trace_of(&moving.top)])
                .expect("the instance buffer is up to date");
            moving.assert_at(1, &format!("{change:?}"));
        }
    }
}

/// Checks an update of the top-level structure whose instance names another
/// bottom-level structure than its build, or the same one after a build of it
/// or a copy into it. The update is refused when the instances hold
/// `handles`, and a build then takes its place.
pub(crate) fn check_an_update_of_the_references(
    device: &Device,
    record_trace: RecordTrace<'_>,
    handles: bool,
) {
    let cases = [
        (None, "names another bottom-level structure"),
        (Some(Change::Rebuild), "was built or copied into"),
        (Some(Change::Copy), "was built or copied into"),
    ];
    for (change, reason) in cases {
        let (moving, _instances) = Moving::new(device, record_trace);
        let (other, _scratch) = triangle_at(device, &moving.queue, &moving.vertices[1]);
        let named = match change {
            Some(change) => {
                moving.change(change);
                &moving.bottom
            }
            None => &other,
        };
        let instances = one_instance(device, named, 1);
        let build = record(&moving.queue, |encoder| {
            if handles {
                let inputs = AccelerationStructureBuildInputs::Instances {
                    buffer: &instances,
                    count: 1,
                };
                let update =
                    AccelerationStructureBuildDesc::new(&moving.top, inputs, &moving.top_scratch)
                        .with_flags(FLAGS)
                        .with_mode(AccelerationStructureBuildMode::Update {
                            source: &moving.top,
                        });
                let error = assert_refused(
                    encoder.build_acceleration_structure(&update),
                    ErrorKind::InvalidArgument,
                    Operation::BuildAccelerationStructure,
                    reason,
                );
                assert!(error.to_string().contains(reason), "{error}");
            }
            moving.build_top(encoder, &instances, !handles);
        });
        moving
            .queue
            .submit([build, moving.trace_of(&moving.top)])
            .expect("the top-level structure is up to date");
        moving.assert_at(1, &format!("{change:?}"));
    }
}

/// Checks frames that change the bottom-level structure, build the top-level
/// structure, and trace it, each in a command buffer of its own, in one
/// submission and in three. The bottom-level structure is updated in place
/// with `update`, and built again otherwise.
pub(crate) fn check_frames(device: &Device, record_trace: RecordTrace<'_>, update: bool) {
    let (moving, instances) = Moving::new(device, record_trace);
    let queue = &moving.queue;
    for frame in 0..6 {
        let place = (frame + 1) % 2;
        let trace = moving.trace_of(&moving.top);
        let bottom = record(queue, |encoder| {
            moving.build_bottom(encoder, place, update);
        });
        let top = record(queue, |encoder| {
            moving.build_top(encoder, &instances, false);
        });
        let commands = [bottom, top, trace];
        if frame < 3 {
            queue
                .submit(commands)
                .expect("the frame is valid in one submission");
        } else {
            for commands in commands {
                queue
                    .submit([commands])
                    .expect("the frame is valid in three submissions");
            }
        }
        moving.assert_at(place, &format!("frame {frame}"));
    }
}

/// Checks frames that update compacted copies of both structures in place,
/// each in a submission that the device finishes before the next, and trace
/// them.
pub(crate) fn check_updates_of_compacted_structures(
    device: &Device,
    record_trace: RecordTrace<'_>,
) {
    let (moving, instances) = Moving::compacted(device, record_trace);
    let queue = &moving.queue;
    submit(queue, |encoder| moving.trace(encoder, &moving.top));
    moving.assert_at(0, "before the updates");
    for frame in 0..4 {
        let place = (frame + 1) % 2;
        submit(queue, |encoder| moving.build_bottom(encoder, place, true));
        submit(queue, |encoder| moving.build_top(encoder, &instances, true));
        submit(queue, |encoder| moving.trace(encoder, &moving.top));
        moving.assert_at(place, &format!("frame {frame}"));
    }
}

/// Checks that a trace is valid before a change of the bottom-level
/// structure in the same submission, in the same command buffer and in
/// another.
pub(crate) fn check_a_change_after_the_trace(device: &Device, record_trace: RecordTrace<'_>) {
    for same_buffer in [true, false] {
        let (moving, _instances) = Moving::new(device, record_trace);
        let queue = &moving.queue;
        let commands = if same_buffer {
            vec![record(queue, |encoder| {
                moving.trace(encoder, &moving.top);
                moving.build_bottom(encoder, 1, false);
            })]
        } else {
            let change = record(queue, |encoder| moving.build_bottom(encoder, 1, false));
            vec![moving.trace_of(&moving.top), change]
        };
        queue
            .submit(commands)
            .expect("the trace runs before the change");
        moving.assert_at(0, &format!("same command buffer: {same_buffer}"));
        assert_submit_refused(queue, moving.trace_of(&moving.top), STALE_TOP);
    }
}

/// Runs `check` with the ray queries of the kernel on the device of the test
/// `test`, and asserts that slang-rhi reported no error.
fn with_ray_queries(test: &str, check: impl FnOnce(&Device, RecordTrace<'_>)) {
    let Some((device, _queue, messages, kernel)) = setup(test) else {
        return;
    };
    check(&device, &|encoder, buffers, top| {
        record_run(encoder, &kernel, [2, 1, 1], |root| {
            set_trace(root, buffers, top, 0xFF)
        });
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_top_level_structure_is_refused_after_a_change_of_its_bottom_level_structure() {
    with_ray_queries(
        "a_top_level_structure_is_refused_after_a_change_of_its_bottom_level_structure",
        check_a_changed_bottom_level_structure,
    );
}

#[test]
fn an_instance_buffer_older_than_a_change_of_its_bottom_level_structure_builds() {
    with_ray_queries(
        "an_instance_buffer_older_than_a_change_of_its_bottom_level_structure_builds",
        |device, record_trace| check_an_old_instance_buffer(device, record_trace, false),
    );
}

#[test]
fn an_update_of_a_top_level_structure_takes_other_bottom_level_structures() {
    with_ray_queries(
        "an_update_of_a_top_level_structure_takes_other_bottom_level_structures",
        |device, record_trace| check_an_update_of_the_references(device, record_trace, false),
    );
}

#[test]
fn a_frame_of_a_change_a_build_and_a_trace_runs_in_one_submission_and_in_three() {
    with_ray_queries(
        "a_frame_of_a_change_a_build_and_a_trace_runs_in_one_submission_and_in_three",
        |device, record_trace| check_frames(device, record_trace, false),
    );
}

#[test]
fn updates_of_compacted_structures_move_what_a_ray_query_hits() {
    with_ray_queries(
        "updates_of_compacted_structures_move_what_a_ray_query_hits",
        check_updates_of_compacted_structures,
    );
}

#[test]
fn an_update_of_a_compacted_structure_into_another_of_its_size_is_hit() {
    with_ray_queries(
        "an_update_of_a_compacted_structure_into_another_of_its_size_is_hit",
        |device, record_trace| {
            let (moving, instances) = Moving::compacted(device, record_trace);
            let source = &moving.top;
            let updated = device
                .create_acceleration_structure(source.kind(), source.size(), FLAGS)
                .expect("slang-rhi creates the structure");
            let inputs = AccelerationStructureBuildInputs::Instances {
                buffer: &instances,
                count: 1,
            };
            submit(&moving.queue, |encoder| {
                encoder
                    .build_acceleration_structure(
                        &AccelerationStructureBuildDesc::new(&updated, inputs, &moving.top_scratch)
                            .with_flags(FLAGS)
                            .with_mode(AccelerationStructureBuildMode::Update { source }),
                    )
                    .expect("the update records");
            });
            submit(&moving.queue, |encoder| moving.trace(encoder, &updated));
            moving.assert_at(0, "the other structure");
        },
    );
}

#[test]
fn a_ray_query_before_a_change_of_a_bottom_level_structure_in_its_submission_is_valid() {
    with_ray_queries(
        "a_ray_query_before_a_change_of_a_bottom_level_structure_in_its_submission_is_valid",
        check_a_change_after_the_trace,
    );
}

#[test]
fn a_clone_copy_recorded_before_a_rebuild_of_its_source_is_refused() {
    let Some((device, queue, messages, kernel)) =
        setup("a_clone_copy_recorded_before_a_rebuild_of_its_source_is_refused")
    else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let first = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let second = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let of_first = one_instance(&device, &first, 1);
    let of_second = one_instance(&device, &second, 2);
    let kind = AccelerationStructureKind::TopLevel;
    let inputs = AccelerationStructureBuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let (source, _sizes, build_scratch) = create(
        &device,
        &inputs,
        kind,
        AccelerationStructureBuildFlags::empty(),
    );
    build_top(&queue, &source, &of_first, &build_scratch);
    let copy = device
        .create_acceleration_structure(
            kind,
            source.size(),
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    let record_copy = |encoder: &mut CommandEncoder| {
        encoder
            .copy_acceleration_structure(&copy, &source, AccelerationStructureCopyMode::Clone)
            .expect("the copy records");
    };

    let stale = record(&queue, record_copy);
    build_top(&queue, &source, &of_second, &build_scratch);
    assert_submit_refused(&queue, stale, STALE);

    submit(&queue, record_copy);
    drop((source, first, second, of_first, of_second));
    for _ in 0..4 {
        submit(&queue, |_| {});
    }
    let _reused: Vec<Buffer> = (0..64).map(|_| input_buffer(&device, &TRIANGLE)).collect();
    let ray = [[0.25, 0.25, -1.0]];
    assert_hits(
        &trace(&device, &kernel, &copy, &ray, 0xFF),
        &[triangle_hit(2, 0.25, 0.25, 0)],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_compacted_copy_recorded_before_a_larger_rebuild_of_its_source_is_refused() {
    let Some((device, queue, messages, _kernel)) =
        setup("a_compacted_copy_recorded_before_a_larger_rebuild_of_its_source_is_refused")
    else {
        return;
    };
    let kind = AccelerationStructureKind::BottomLevel;
    let flags = AccelerationStructureBuildFlags::ALLOW_COMPACTION;
    let vertices = input_buffer(&device, &TRIANGLE.repeat(256));
    let small = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let large = [
        AccelerationStructureBuildInputTriangles::new(&vertices, 3 * 256)
            .with_flags(AccelerationStructureGeometryFlags::OPAQUE),
    ];
    let (source, _sizes, build_scratch) = create(
        &device,
        &AccelerationStructureBuildInputs::Triangles(&large),
        kind,
        flags,
    );
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    let build = |geometry: &[AccelerationStructureBuildInputTriangles<'_>]| {
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &AccelerationStructureBuildDesc::new(
                        &source,
                        AccelerationStructureBuildInputs::Triangles(geometry),
                        &build_scratch,
                    )
                    .with_flags(flags)
                    .with_compacted_size_query(&query),
                )
                .expect("the build records");
        });
        query
            .read()
            .expect("the query reads")
            .expect("the device has run the build")
    };
    let size = build(&small);
    let compact = device
        .create_acceleration_structure(kind, size, flags)
        .expect("slang-rhi creates the structure");
    let stale = record(&queue, |encoder| {
        encoder
            .copy_acceleration_structure(&compact, &source, AccelerationStructureCopyMode::Compact)
            .expect("the copy records");
    });
    build(&large);
    assert_submit_refused(&queue, stale, STALE);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_update_recorded_before_a_rebuild_of_its_source_from_boxes_is_refused() {
    let Some((device, queue, messages, _kernel)) =
        setup("an_update_recorded_before_a_rebuild_of_its_source_from_boxes_is_refused")
    else {
        return;
    };
    let kind = AccelerationStructureKind::BottomLevel;
    let flags = AccelerationStructureBuildFlags::ALLOW_UPDATE;
    let vertices = input_buffer(&device, &TRIANGLE);
    let triangles = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)];
    let triangles = AccelerationStructureBuildInputs::Triangles(&triangles);
    let corners = input_buffer(&device, &BOX);
    let boxes = [AccelerationStructureBuildInputProceduralPrimitives::new(
        &corners, 1,
    )];
    let boxes = AccelerationStructureBuildInputs::ProceduralPrimitives(&boxes);
    let size_of = |inputs| {
        device
            .acceleration_structure_sizes(inputs, flags)
            .expect("slang-rhi reports the sizes")
    };
    let (of_triangles, of_boxes) = (size_of(&triangles), size_of(&boxes));
    let structure = device
        .create_acceleration_structure(
            kind,
            of_triangles
                .acceleration_structure_size()
                .max(of_boxes.acceleration_structure_size()),
            flags,
        )
        .expect("slang-rhi creates the structure");
    let scratch = scratch(
        &device,
        of_triangles
            .scratch_size()
            .max(of_triangles.update_scratch_size())
            .max(of_boxes.scratch_size()),
    );
    let build = |inputs| {
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &AccelerationStructureBuildDesc::new(&structure, inputs, &scratch)
                        .with_flags(flags),
                )
                .expect("the build records");
        });
    };
    build(triangles);
    let stale = record(&queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(&structure, triangles, &scratch)
                    .with_flags(flags)
                    .with_mode(AccelerationStructureBuildMode::Update { source: &structure }),
            )
            .expect("the update records");
    });
    build(boxes);
    assert_submit_refused(&queue, stale, STALE);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_ray_query_recorded_before_a_rebuild_of_its_structure_traces_the_rebuilt_structure() {
    let Some((device, queue, messages, kernel)) = setup(
        "a_ray_query_recorded_before_a_rebuild_of_its_structure_traces_the_rebuilt_structure",
    ) else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let first = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let second = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let of_first = one_instance(&device, &first, 1);
    let of_second = one_instance(&device, &second, 2);
    let inputs = AccelerationStructureBuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let kind = AccelerationStructureKind::TopLevel;
    let (top, _sizes, build_scratch) = create(
        &device,
        &inputs,
        kind,
        AccelerationStructureBuildFlags::empty(),
    );
    build_top(&queue, &top, &of_first, &build_scratch);
    let origins = shader_buffer(&device, &bytes(&[0.25, 0.25, -1.0]));
    let results = float_buffer(&device, &MISS);
    let commands = record(&queue, |encoder| {
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_trace(root, (&origins, &results), &top, 0xFF)
        });
    });
    build_top(&queue, &top, &of_second, &build_scratch);
    drop((top, first, second, of_first, of_second));
    queue
        .submit([commands])
        .expect("the queue receives the pass");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_hits(
        read(&device, &results).as_chunks::<6>().0,
        &[triangle_hit(2, 0.25, 0.25, 0)],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_whose_structure_was_rebuilt_over_one_that_its_command_buffer_writes_is_refused() {
    let Some((device, queue, messages, kernel)) = setup(
        "a_pass_whose_structure_was_rebuilt_over_one_that_its_command_buffer_writes_is_refused",
    ) else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let triangles = AccelerationStructureBuildInputs::Triangles(&geometry);
    let first = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let (second, _sizes, second_scratch) = submit_build(
        &device,
        &queue,
        triangles,
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    );
    let of_first = one_instance(&device, &first, 1);
    let of_second = one_instance(&device, &second, 2);
    let inputs = AccelerationStructureBuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let kind = AccelerationStructureKind::TopLevel;
    let (top, _sizes, build_scratch) = create(
        &device,
        &inputs,
        kind,
        AccelerationStructureBuildFlags::empty(),
    );
    build_top(&queue, &top, &of_first, &build_scratch);
    let origins = shader_buffer(&device, &bytes(&[0.25, 0.25, -1.0]));
    let results = float_buffer(&device, &MISS);
    let record_pass = || {
        record(&queue, |encoder| {
            encoder
                .build_acceleration_structure(&AccelerationStructureBuildDesc::new(
                    &second,
                    triangles,
                    &second_scratch,
                ))
                .expect("the rebuild of the bottom-level structure records");
            record_run(encoder, &kernel, [1, 1, 1], |root| {
                set_trace(root, (&origins, &results), &top, 0xFF)
            });
        })
    };
    let hit = || read(&device, &results).as_chunks::<6>().0.to_vec();

    queue
        .submit([record_pass()])
        .expect("the bound structure names another bottom-level structure");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_hits(&hit(), &[triangle_hit(1, 0.25, 0.25, 0)]);

    let refused = record_pass();
    build_top(&queue, &top, &of_second, &build_scratch);
    assert_submit_refused(&queue, refused, STALE_TOP);
    queue.wait_on_host().expect("the queue has no more work");
    assert_hits(&hit(), &[triangle_hit(1, 0.25, 0.25, 0)]);
    assert_eq!(messages.errors(), []);
}

//! The tests of command buffers that read an acceleration structure and that
//! a program submits after another command buffer has changed the structure.

use slang_rhi::{
    AabbGeometry, AccelerationStructureKind, Buffer, Build, BuildFlags, BuildInputs, BuildMode,
    CommandBuffer, CommandEncoder, CopyMode, ErrorKind, GeometryFlags, Operation, Queue,
    TriangleGeometry,
};

use super::{
    BOX, MISS, TRIANGLE, assert_hits, assert_refused, build_top, create, input_buffer,
    one_instance, scratch, set_trace, setup, submit_build, trace, triangle, triangle_hit,
};
use crate::common::{bytes, float_buffer, read, record, record_run, shader_buffer, submit};

/// Asserts that the submission of `commands` to `queue` is refused with a
/// text that holds `reason`.
fn assert_submit_refused(queue: &Queue, commands: CommandBuffer, reason: &str) {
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

#[test]
fn a_clone_copy_recorded_before_a_rebuild_of_its_source_is_refused() {
    let Some((device, queue, messages, kernel)) =
        setup("a_clone_copy_recorded_before_a_rebuild_of_its_source_is_refused")
    else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let first = triangle(&device, &queue, &vertices, BuildFlags::empty());
    let second = triangle(&device, &queue, &vertices, BuildFlags::empty());
    let of_first = one_instance(&device, &first, 1);
    let of_second = one_instance(&device, &second, 2);
    let kind = AccelerationStructureKind::TopLevel;
    let inputs = BuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let (source, _sizes, build_scratch) = create(&device, &inputs, kind, BuildFlags::empty());
    build_top(&queue, &source, &of_first, &build_scratch);
    let copy = device
        .create_acceleration_structure(kind, source.size(), BuildFlags::empty())
        .expect("slang-rhi creates the structure");
    let record_copy = |encoder: &mut CommandEncoder| {
        encoder
            .copy_acceleration_structure(&copy, &source, CopyMode::Clone)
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
    let flags = BuildFlags::ALLOW_COMPACTION;
    let vertices = input_buffer(&device, &TRIANGLE.repeat(256));
    let small = [TriangleGeometry::new(&vertices, 3).with_flags(GeometryFlags::OPAQUE)];
    let large = [TriangleGeometry::new(&vertices, 3 * 256).with_flags(GeometryFlags::OPAQUE)];
    let (source, _sizes, build_scratch) =
        create(&device, &BuildInputs::Triangles(&large), kind, flags);
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    let build = |geometry: &[TriangleGeometry<'_>]| {
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &Build::new(&source, BuildInputs::Triangles(geometry), &build_scratch)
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
            .copy_acceleration_structure(&compact, &source, CopyMode::Compact)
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
    let flags = BuildFlags::ALLOW_UPDATE;
    let vertices = input_buffer(&device, &TRIANGLE);
    let triangles = [TriangleGeometry::new(&vertices, 3)];
    let triangles = BuildInputs::Triangles(&triangles);
    let corners = input_buffer(&device, &BOX);
    let boxes = [AabbGeometry::new(&corners, 1)];
    let boxes = BuildInputs::Aabbs(&boxes);
    let size_of = |inputs| {
        device
            .acceleration_structure_sizes(inputs, flags)
            .expect("slang-rhi reports the sizes")
    };
    let (of_triangles, of_boxes) = (size_of(&triangles), size_of(&boxes));
    let structure = device
        .create_acceleration_structure(
            kind,
            of_triangles.structure_size().max(of_boxes.structure_size()),
            flags,
        )
        .expect("slang-rhi creates the structure");
    let scratch = scratch(
        &device,
        of_triangles
            .build_scratch_size()
            .max(of_triangles.update_scratch_size())
            .max(of_boxes.build_scratch_size()),
    );
    let build = |inputs| {
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &Build::new(&structure, inputs, &scratch).with_flags(flags),
                )
                .expect("the build records");
        });
    };
    build(triangles);
    let stale = record(&queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &Build::new(&structure, triangles, &scratch)
                    .with_flags(flags)
                    .with_mode(BuildMode::Update { source: &structure }),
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
    let first = triangle(&device, &queue, &vertices, BuildFlags::empty());
    let second = triangle(&device, &queue, &vertices, BuildFlags::empty());
    let of_first = one_instance(&device, &first, 1);
    let of_second = one_instance(&device, &second, 2);
    let inputs = BuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let kind = AccelerationStructureKind::TopLevel;
    let (top, _sizes, build_scratch) = create(&device, &inputs, kind, BuildFlags::empty());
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
    let geometry = [TriangleGeometry::new(&vertices, 3).with_flags(GeometryFlags::OPAQUE)];
    let triangles = BuildInputs::Triangles(&geometry);
    let first = triangle(&device, &queue, &vertices, BuildFlags::empty());
    let (second, _sizes, second_scratch) = submit_build(
        &device,
        &queue,
        triangles,
        AccelerationStructureKind::BottomLevel,
        BuildFlags::empty(),
    );
    let of_first = one_instance(&device, &first, 1);
    let of_second = one_instance(&device, &second, 2);
    let inputs = BuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let kind = AccelerationStructureKind::TopLevel;
    let (top, _sizes, build_scratch) = create(&device, &inputs, kind, BuildFlags::empty());
    build_top(&queue, &top, &of_first, &build_scratch);
    let origins = shader_buffer(&device, &bytes(&[0.25, 0.25, -1.0]));
    let results = float_buffer(&device, &MISS);
    let record_pass = || {
        record(&queue, |encoder| {
            encoder
                .build_acceleration_structure(&Build::new(&second, triangles, &second_scratch))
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
    assert_submit_refused(
        &queue,
        refused,
        "names a bottom-level structure that the same command buffer writes",
    );
    queue.wait_on_host().expect("the queue has no more work");
    assert_hits(&hit(), &[triangle_hit(1, 0.25, 0.25, 0)]);
    assert_eq!(messages.errors(), []);
}

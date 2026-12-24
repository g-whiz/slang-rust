//! The tests of command buffers that read an acceleration structure and that
//! a program submits after another command buffer has changed the structure.

use slang_rhi::{
    AabbGeometry, AccelerationStructure, AccelerationStructureKind, Buffer, Build, BuildFlags,
    BuildInputs, BuildMode, CommandBuffer, CommandEncoder, CopyMode, Device, ErrorKind,
    GeometryFlags, Instance, InstanceBuffer, Operation, Queue, TriangleGeometry,
};

use super::{
    BOX, IDENTITY, MISS, TRIANGLE, assert_hits, input_buffer, scratch, set_scene, setup, trace,
    triangle, triangle_hit,
};
use crate::common::{bytes, float_buffer, read, set_buffer, shader_buffer, submit};

/// Records commands with `f` and returns the finished command buffer, which
/// the caller submits later.
fn record(queue: &Queue, f: impl FnOnce(&mut CommandEncoder)) -> CommandBuffer {
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    f(&mut encoder);
    encoder.finish().expect("the encoder finishes")
}

/// Asserts that `queue` refuses `commands`, because the source of its one
/// command has changed.
fn assert_stale(queue: &Queue, commands: CommandBuffer) {
    let error = queue
        .submit([commands])
        .expect_err("the source has changed since the recording");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), Operation::Submit, "{error}");
    assert!(
        error
            .to_string()
            .contains("built, updated, or copied into after the command was recorded"),
        "{error}"
    );
}

/// Creates a structure that a build of `inputs` with `flags` fills, and a
/// scratch buffer for that build.
fn create(
    device: &Device,
    kind: AccelerationStructureKind,
    inputs: &BuildInputs<'_>,
    flags: BuildFlags,
) -> (AccelerationStructure, Buffer) {
    let sizes = device
        .acceleration_structure_sizes(inputs, flags)
        .expect("slang-rhi reports the sizes");
    let structure = device
        .create_acceleration_structure(kind, sizes.structure_size(), flags)
        .expect("slang-rhi creates the structure");
    (structure, scratch(device, sizes.build_scratch_size()))
}

/// Returns an instance buffer of one instance of `bottom` with the
/// identifier `id`.
fn one_instance(device: &Device, bottom: &AccelerationStructure, id: u32) -> InstanceBuffer {
    device
        .create_instance_buffer(&[Instance::new(bottom, IDENTITY).with_id(id)])
        .expect("slang-rhi creates the instance buffer")
}

/// Submits a build of `top` over the one instance of `instances`, and waits
/// for it.
fn build_top(
    queue: &Queue,
    top: &AccelerationStructure,
    instances: &InstanceBuffer,
    scratch: &Buffer,
) {
    submit(queue, |encoder| {
        let inputs = BuildInputs::Instances {
            buffer: instances,
            count: 1,
        };
        encoder
            .build_acceleration_structure(&Build::new(top, inputs, scratch))
            .expect("the build records");
    });
}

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
    let (source, build_scratch) = create(&device, kind, &inputs, BuildFlags::empty());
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
    assert_stale(&queue, stale);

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
    let (source, build_scratch) = create(&device, kind, &BuildInputs::Triangles(&large), flags);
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
    assert_stale(&queue, stale);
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
    assert_stale(&queue, stale);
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
    let (top, build_scratch) = create(&device, kind, &inputs, BuildFlags::empty());
    build_top(&queue, &top, &of_first, &build_scratch);
    let origins = shader_buffer(&device, &bytes(&[0.25, 0.25, -1.0]));
    let results = float_buffer(&device, &MISS);
    let commands = record(&queue, |encoder| {
        encoder
            .compute_pass(|pass| {
                let mut root = pass.bind_pipeline(&kernel)?;
                set_buffer(&mut root, "origins", &origins)?;
                set_buffer(&mut root, "results", &results)?;
                set_scene(&mut root, &top)?;
                let offset = root.offset_of("mask")?.expect("mask");
                root.set_data(offset, &0xFF_u32.to_le_bytes())?;
                drop(root);
                pass.dispatch([1, 1, 1])
            })
            .expect("the pass records");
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

//! The tests of opacity micromaps, with checks that the tests of OptiX share.
//!
//! The scene has four triangles at z = 1, whose corners are (x, -0.5),
//! (x + 1, -0.5), and (x + 0.5, 0.5), or 0.8 instead of 1 for the first two.
//! The micromap has four entries: a transparent and an opaque one without
//! subdivision, one of four micro-triangles in two states, and one of four in
//! four states. The micro-triangles of the level 1 are, in their order, the one
//! at the first corner, the one in the middle, and those at the second and the
//! third corner.
//!
//! One ray goes to each of the first two triangles and one to each
//! micro-triangle of the other two. Each ray writes three values: 1 for a hit
//! and 0 for a miss, the index of the primitive or -1, and 1 when an any-hit
//! entry point ran or the ray query saw a candidate. The geometry is not
//! opaque, so only a triangle without a known opaque state runs that code.

use std::io::Write as _;

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
    AccelerationStructureBuildMode, AccelerationStructureCopyMode,
    AccelerationStructureInstanceDesc, AccelerationStructureInstanceFlags,
    AccelerationStructureKind, Buffer, BufferDesc, BufferUsage, CommandEncoder, ComputePipeline,
    Device, DeviceType, ErrorKind, HitGroupDesc, Micromap, MicromapBuildDesc, MicromapBuildFlags,
    MicromapData, MicromapEntry, MicromapTriangle, MicromapUsage, OpacityMicromapFormat,
    OpacityMicromapIndex, OpacityMicromapLink, OpacityMicromapLinkData,
    OpacityMicromapSpecialIndex, Operation, RayTracingPipeline, RayTracingPipelineDesc,
    RayTracingPipelineFlags, RayTracingSizes, ShaderObject, ShaderTable, ShaderTableDesc,
};

use super::{
    IDENTITY, NEEDS, PIPELINE_NEEDS, assert_refused, create, input_buffer, pipeline_and_table_of,
    portable, scratch, set_scene, submit_build, top_level, triangle,
};
use crate::common::{
    Messages, RayTracingFeature, bindless_device, bytes, float_buffer, link_all, pipeline,
    ray_tracing_device, read, record, record_rays, run, run_rays, set_buffer, shader_buffer,
    submit,
};

/// The program of the ray tracing pipeline.
pub(crate) const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float hit : read(caller) : write(caller, closesthit);
    float primitive : read(caller) : write(caller, closesthit);
    float anyHit : read(caller) : write(caller, anyhit);
};

StructuredBuffer<float> origins;
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;

[shader("raygeneration")]
void rayGen()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = float3(origins[index * 2], origins[index * 2 + 1], 0.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    Payload payload;
    payload.hit = 0.0;
    payload.primitive = -1.0;
    payload.anyHit = 0.0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 0, 0, ray, payload);
    results[index * 3] = payload.hit;
    results[index * 3 + 1] = payload.primitive;
    results[index * 3 + 2] = payload.anyHit;
}

[shader("miss")]
void miss(inout Payload payload)
{
}

[shader("closesthit")]
void closestHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.hit = 1.0;
    payload.primitive = float(PrimitiveIndex());
}

[shader("anyhit")]
void anyHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.anyHit = 1.0;
}
"#;

/// The entry points of [`PROGRAM`].
pub(crate) const ENTRY_POINTS: [&str; 4] = ["rayGen", "miss", "closestHit", "anyHit"];

/// The kernel that traces the same rays with a ray query.
pub(crate) const QUERY: &str = r#"
StructuredBuffer<float> origins;
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    uint index = thread.x;
    RayDesc ray;
    ray.Origin = float3(origins[index * 2], origins[index * 2 + 1], 0.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    float candidate = 0.0;
    while (query.Proceed())
    {
        candidate = 1.0;
        query.CommitNonOpaqueTriangleHit();
    }
    bool hit = query.CommittedStatus() == COMMITTED_TRIANGLE_HIT;
    results[index * 3] = hit ? 1.0 : 0.0;
    results[index * 3 + 1] = hit ? float(query.CommittedPrimitiveIndex()) : -1.0;
    results[index * 3 + 2] = candidate;
}
"#;

/// The first corners of the triangles in x, with the width.
const TRIANGLES: [(f32, f32); 4] = [(-0.9, 0.8), (0.1, 0.8), (1.0, 1.0), (3.0, 1.0)];

/// The origins of the rays in x and y.
const RAYS: [[f32; 2]; 10] = [
    [-0.5, 0.0],
    [0.5, 0.0],
    [1.25, -1.0 / 3.0],
    [1.5, -1.0 / 6.0],
    [1.75, -1.0 / 3.0],
    [1.5, 1.0 / 6.0],
    [3.25, -1.0 / 3.0],
    [3.5, -1.0 / 6.0],
    [3.75, -1.0 / 3.0],
    [3.5, 1.0 / 6.0],
];

/// The triangle that each ray of [`RAYS`] goes to.
const TARGETS: [u8; 10] = [0, 1, 2, 2, 2, 2, 3, 3, 3, 3];

/// The entries of the micromap. The four states of the last one are, in the
/// order of the micro-triangles, transparent, opaque, unknown and rather
/// transparent, and unknown and rather opaque.
const ENTRIES: [MicromapEntry<'static>; 4] = [
    entry(0, OpacityMicromapFormat::TwoState, &[0]),
    entry(0, OpacityMicromapFormat::TwoState, &[1]),
    entry(1, OpacityMicromapFormat::TwoState, &[0b1010]),
    entry(1, OpacityMicromapFormat::FourState, &[0b1110_0100]),
];

const fn entry(
    subdivision_level: u32,
    format: OpacityMicromapFormat,
    data: &'static [u8],
) -> MicromapEntry<'static> {
    MicromapEntry {
        subdivision_level,
        format,
        data,
    }
}

/// What a ray meets at its target.
#[derive(Clone, Copy)]
enum State {
    Transparent,
    Opaque,
    Unknown,
}

use State::{Opaque, Transparent, Unknown};

/// The states of the entries from the first to the last triangle.
const LINEAR: [State; 10] = [
    Transparent,
    Opaque,
    Transparent,
    Opaque,
    Transparent,
    Opaque,
    Transparent,
    Opaque,
    Unknown,
    Unknown,
];

/// As [`LINEAR`], with each unknown state turned into a known one.
const LINEAR_2_STATE: [State; 10] = [
    Transparent,
    Opaque,
    Transparent,
    Opaque,
    Transparent,
    Opaque,
    Transparent,
    Opaque,
    Transparent,
    Opaque,
];

/// A function that traces [`RAYS`], moved by a distance along x, against a
/// structure and returns the values of each ray.
pub(crate) type Trace<'a> = &'a dyn Fn(&AccelerationStructure, f32) -> Vec<[f32; 3]>;

/// Asserts that each ray met the state of `expected`.
fn assert_states(actual: &[[f32; 3]], expected: &[State; 10], what: &str) {
    let expected: Vec<[f32; 3]> = expected
        .iter()
        .zip(TARGETS)
        .map(|(state, target)| match state {
            Transparent => [0.0, -1.0, 0.0],
            Opaque => [1.0, f32::from(target), 0.0],
            Unknown => [1.0, f32::from(target), 1.0],
        })
        .collect();
    assert_eq!(actual, expected, "{what}");
}

/// A buffer of the vertices of [`TRIANGLES`], moved by `distance` along x.
fn vertices(device: &Device, distance: f32) -> Buffer {
    let values: Vec<f32> = TRIANGLES
        .iter()
        .flat_map(|(first, width)| {
            let x = first + distance;
            [
                [x, -0.5, 1.0],
                [x + width, -0.5, 1.0],
                [x + width / 2.0, 0.5, 1.0],
            ]
        })
        .flatten()
        .collect();
    input_buffer(device, &values)
}

/// Creates a micromap that the build of `desc` fits, with a scratch buffer.
fn empty_micromap(device: &Device, desc: &MicromapBuildDesc<'_>) -> (Micromap, Buffer) {
    let sizes = device
        .micromap_sizes(desc)
        .expect("slang-rhi reports the sizes");
    let micromap = device
        .create_micromap(sizes.micromap_size())
        .expect("slang-rhi creates the micromap");
    assert_eq!(micromap.size(), sizes.micromap_size());
    (micromap, scratch(device, sizes.scratch_size()))
}

/// Builds a micromap from `desc` and waits.
fn built_micromap(device: &Device, desc: &MicromapBuildDesc<'_>) -> Micromap {
    let (micromap, scratch) = empty_micromap(device, desc);
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| {
            encoder
                .build_micromap(desc, &micromap, &scratch)
                .expect("the build records");
        },
    );
    micromap
}

fn data(device: &Device) -> MicromapData {
    MicromapData::new(device, &ENTRIES).expect("the crate creates the data")
}

/// The four triangles of `vertices` with the link `link`.
fn geometry<'a>(
    vertices: &'a Buffer,
    link: OpacityMicromapLink<'a>,
) -> AccelerationStructureBuildInputTriangles<'a> {
    AccelerationStructureBuildInputTriangles::new(vertices, 12).with_opacity_micromap(link)
}

/// Builds the bottom-level structure of the triangles with the link `link`.
fn linked(device: &Device, link: OpacityMicromapLink<'_>) -> AccelerationStructure {
    let queue = device.queue().expect("the device has a queue");
    let vertices = vertices(device, 0.0);
    super::build(
        device,
        &queue,
        AccelerationStructureBuildInputs::Triangles(&[geometry(&vertices, link)]),
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    )
    .0
}

/// Builds a top-level structure of one instance of `bottom` with `flags`.
fn top(
    device: &Device,
    bottom: &AccelerationStructure,
    flags: AccelerationStructureInstanceFlags,
) -> AccelerationStructure {
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(bottom, IDENTITY).with_flags(flags)
        ])
        .expect("slang-rhi creates the instance buffer");
    let queue = device.queue().expect("the device has a queue");
    top_level(
        device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    )
}

const NO_FLAGS: AccelerationStructureInstanceFlags = AccelerationStructureInstanceFlags::empty();

/// The instance flag that turns each unknown state into a known one.
const FORCE_2_STATE: AccelerationStructureInstanceFlags =
    AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE;

/// Checks the states of a linear link, and the override to two states by the
/// instance.
pub(crate) fn check_linear_states(device: &Device, trace: Trace<'_>) {
    let data = data(device);
    let micromap = built_micromap(
        device,
        &MicromapBuildDesc::from_data(&data).with_flags(MicromapBuildFlags::PREFER_FAST_TRACE),
    );
    let link = OpacityMicromapLinkData::linear(&data, 0, 4).expect("the entries exist");
    let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
    let bottom = linked(device, link);
    let plain = top(device, &bottom, NO_FLAGS);
    assert_states(&trace(&plain, 0.0), &LINEAR, "no override");
    let forced = top(device, &bottom, FORCE_2_STATE);
    assert_states(&trace(&forced, 0.0), &LINEAR_2_STATE, "the instance flag");
}

/// Checks indexed links with entries out of order and each special index.
pub(crate) fn check_indexed_states(device: &Device, trace: Trace<'_>) {
    use OpacityMicromapIndex::{Entry, Special};
    use OpacityMicromapSpecialIndex::{
        FullyOpaque, FullyTransparent, FullyUnknownOpaque, FullyUnknownTransparent,
    };
    let data = data(device);
    let micromap = built_micromap(device, &MicromapBuildDesc::from_data(&data));
    for (indices, plain, forced) in [
        (
            [
                Special(FullyUnknownTransparent),
                Special(FullyTransparent),
                Entry(3),
                Special(FullyUnknownOpaque),
            ],
            [
                Unknown,
                Transparent,
                Transparent,
                Opaque,
                Unknown,
                Unknown,
                Unknown,
                Unknown,
                Unknown,
                Unknown,
            ],
            [
                Transparent,
                Transparent,
                Transparent,
                Opaque,
                Transparent,
                Opaque,
                Opaque,
                Opaque,
                Opaque,
                Opaque,
            ],
        ),
        (
            [Special(FullyOpaque), Entry(0), Entry(1), Entry(2)],
            [
                Opaque,
                Transparent,
                Opaque,
                Opaque,
                Opaque,
                Opaque,
                Transparent,
                Opaque,
                Transparent,
                Opaque,
            ],
            [
                Opaque,
                Transparent,
                Opaque,
                Opaque,
                Opaque,
                Opaque,
                Transparent,
                Opaque,
                Transparent,
                Opaque,
            ],
        ),
    ] {
        let link =
            OpacityMicromapLinkData::indexed(device, &data, &indices).expect("the entries exist");
        let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
        let bottom = linked(device, link);
        let what = format!("{indices:?}");
        for (flags, states) in [(NO_FLAGS, &plain), (FORCE_2_STATE, &forced)] {
            assert_states(&trace(&top(device, &bottom, flags), 0.0), states, &what);
        }
    }
}

/// Checks a micromap and an indexed link with a base from raw buffers.
#[expect(
    unsafe_code,
    reason = "the unsafe constructors take the raw buffers whose micromap the test traces"
)]
pub(crate) fn check_raw_buffers(device: &Device, trace: Trace<'_>) {
    let input = |bytes: &[u8]| {
        let size = u64::try_from(bytes.len()).expect("the size fits");
        device
            .create_buffer(
                &BufferDesc::new(size, BufferUsage::MICROMAP_BUILD_INPUT),
                Some(bytes),
            )
            .expect("slang-rhi creates the input buffer")
    };
    let bits: Vec<u8> = ENTRIES
        .iter()
        .flat_map(|entry| entry.data)
        .copied()
        .collect();
    let records: Vec<u8> = ENTRIES
        .iter()
        .zip(0..)
        .flat_map(|(entry, data_offset)| {
            MicromapTriangle {
                data_offset,
                subdivision_level: u16::try_from(entry.subdivision_level).expect("a low level"),
                format: entry.format,
            }
            .to_bytes()
        })
        .collect();
    let (bits, records) = (input(&bits), input(&records));
    let usage = |count, subdivision_level, format| MicromapUsage {
        count,
        subdivision_level,
        format,
    };
    let histogram = [
        usage(2, 0, OpacityMicromapFormat::TwoState),
        usage(1, 1, OpacityMicromapFormat::TwoState),
        usage(1, 1, OpacityMicromapFormat::FourState),
    ];
    // SAFETY: `records` holds the four records that `histogram` counts, each
    // with one byte of `bits` at its offset and a level up to 1, and nothing
    // writes the two buffers.
    let desc = unsafe { MicromapBuildDesc::new(&bits, &records, &histogram) };
    let micromap = built_micromap(device, &desc);

    let special = OpacityMicromapSpecialIndex::FullyTransparent.to_bits();
    let indices = [0, special, 2, 1].map(f32::from_bits);
    let indices = input_buffer(device, &indices);
    let used = [
        usage(1, 0, OpacityMicromapFormat::TwoState),
        usage(1, 1, OpacityMicromapFormat::FourState),
        usage(1, 1, OpacityMicromapFormat::TwoState),
    ];
    // SAFETY: no build uses the link before it has the indices below, with
    // which `used` is the histogram of the entries that the triangles name.
    let link = unsafe { OpacityMicromapLink::new(&micromap, &used, 1) };
    // SAFETY: with the base 1, the indices 0, 2, and 1 name the entries 1, 3,
    // and 2, whose histogram is `used`, the other index is special, and
    // nothing writes `indices`.
    let link = unsafe { link.with_indices(&indices) };
    let top = top(device, &linked(device, link), NO_FLAGS);
    assert_states(
        &trace(&top, 0.0),
        &[
            Opaque,
            Transparent,
            Transparent,
            Opaque,
            Unknown,
            Unknown,
            Transparent,
            Opaque,
            Transparent,
            Opaque,
        ],
        "raw buffers with the base 1",
    );
}

/// Checks that a compacted copy that was updated in place keeps its micromap
/// after the program has dropped every handle but the top-level structure.
pub(crate) fn check_lifetime(device: &Device, trace: Trace<'_>) {
    let queue = device.queue().expect("the device has a queue");
    let flags = AccelerationStructureBuildFlags::ALLOW_UPDATE
        | AccelerationStructureBuildFlags::ALLOW_COMPACTION;
    let top = {
        let data = data(device);
        let micromap = built_micromap(device, &MicromapBuildDesc::from_data(&data));
        let link = OpacityMicromapLinkData::linear(&data, 0, 4).expect("the entries exist");
        drop(data);
        let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
        let first = vertices(device, 0.0);
        let built = [geometry(&first, link)];
        let inputs = AccelerationStructureBuildInputs::Triangles(&built);
        let kind = AccelerationStructureKind::BottomLevel;
        let (source, sizes, build_scratch) = create(device, &inputs, kind, flags);
        let query = device
            .create_compacted_size_query()
            .expect("slang-rhi creates the query");
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &AccelerationStructureBuildDesc::new(&source, inputs, &build_scratch)
                        .with_flags(flags)
                        .with_compacted_size_query(&query),
                )
                .expect("the build records");
        });
        let size = query
            .read()
            .expect("the query reads")
            .expect("the device has run the build");
        let compact = device
            .create_acceleration_structure(kind, size, flags)
            .expect("slang-rhi creates the structure");
        submit(&queue, |encoder| {
            encoder
                .copy_acceleration_structure(
                    &compact,
                    &source,
                    AccelerationStructureCopyMode::Compact,
                )
                .expect("the copy records");
        });
        drop(source);
        let moved = vertices(device, 10.0);
        let updated = [geometry(&moved, link)];
        let update_scratch = scratch(device, sizes.update_scratch_size());
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &AccelerationStructureBuildDesc::new(
                        &compact,
                        AccelerationStructureBuildInputs::Triangles(&updated),
                        &update_scratch,
                    )
                    .with_flags(flags)
                    .with_mode(AccelerationStructureBuildMode::Update { source: &compact }),
                )
                .expect("the update records");
            encoder.global_barrier();
        });
        top(device, &compact, NO_FLAGS)
    };
    queue.wait_on_host().expect("the queue finishes");
    assert_states(&trace(&top, 10.0), &LINEAR, "the updated copy");
}

/// Checks each refusal that needs a micromap of a device: a second build, a
/// link before the submission of the build, a link of other data, a geometry
/// of another count of triangles, a base on CUDA, and an update that links in
/// another way or with other index values.
pub(crate) fn check_refusals(device: &Device) {
    let queue = device.queue().expect("the device has a queue");
    let invalid = ErrorKind::InvalidArgument;
    let (data, other_data) = (data(device), data(device));
    let desc = MicromapBuildDesc::from_data(&data);
    let link_data = OpacityMicromapLinkData::linear(&data, 0, 4).expect("the entries exist");
    let not_linked = |micromap: &Micromap, link: &OpacityMicromapLinkData, fragment: &str| {
        let error = assert_refused(
            OpacityMicromapLink::from_data(micromap, link),
            invalid,
            Operation::LinkOpacityMicromap,
            fragment,
        );
        assert!(error.to_string().contains(fragment), "{error}");
    };

    let size_0 = device.create_micromap(0);
    assert_refused(size_0, invalid, Operation::CreateMicromap, "the size 0");

    let (dropped, scratch) = empty_micromap(device, &desc);
    not_linked(&dropped, &link_data, "is not built");
    let commands = record(&queue, |encoder| {
        encoder
            .build_micromap(&desc, &dropped, &scratch)
            .expect("the build records");
    });
    not_linked(&dropped, &link_data, "is not built");
    drop(commands);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let error = assert_refused(
        encoder.build_micromap(&desc, &dropped, &scratch),
        invalid,
        Operation::BuildMicromap,
        "a second build",
    );
    assert!(error.to_string().contains("at most once"), "{error}");
    drop(encoder);

    let micromap = built_micromap(device, &desc);
    let other = built_micromap(device, &MicromapBuildDesc::from_data(&other_data));
    not_linked(&other, &link_data, "was not built from the data");
    let link = OpacityMicromapLink::from_data(&micromap, &link_data).expect("the same data");
    let vertices = vertices(device, 0.0);
    let three =
        [AccelerationStructureBuildInputTriangles::new(&vertices, 9).with_opacity_micromap(link)];
    assert_refused(
        device.acceleration_structure_sizes(
            &AccelerationStructureBuildInputs::Triangles(&three),
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        Operation::GetAccelerationStructureSizes,
        "another count of triangles",
    );

    let based = OpacityMicromapLinkData::linear(&data, 1, 3);
    if device.info().device_type() == DeviceType::Cuda {
        assert_refused(
            based,
            ErrorKind::Unsupported,
            Operation::CreateOpacityMicromapLinkData,
            "a base on CUDA",
        );
    } else {
        based.expect("the entries exist");
    }

    let other_link = OpacityMicromapLinkData::linear(&other_data, 0, 4).expect("the entries exist");
    let other_link = OpacityMicromapLink::from_data(&other, &other_link).expect("the same data");
    let index_data = |entries: [u32; 4]| {
        OpacityMicromapLinkData::indexed(device, &data, &entries.map(OpacityMicromapIndex::Entry))
            .expect("the entries exist")
    };
    let [first, equal, swapped] = [[0, 1, 2, 3], [0, 1, 2, 3], [1, 0, 2, 3]].map(index_data);
    let [first, equal, swapped] = [&first, &equal, &swapped].map(|indices| {
        let link = OpacityMicromapLink::from_data(&micromap, indices).expect("the same data");
        geometry(&vertices, link)
    });
    check_updates(
        device,
        geometry(&vertices, link),
        &[],
        &[
            ("another micromap", geometry(&vertices, other_link)),
            ("an indexed link", first),
            (
                "no link",
                AccelerationStructureBuildInputTriangles::new(&vertices, 12),
            ),
        ],
    );
    check_updates(
        device,
        first,
        &[first, equal],
        &[
            ("other index values", swapped),
            ("a linear link", geometry(&vertices, link)),
        ],
    );
}

/// Builds a structure of `source` and checks that it takes an update to each
/// geometry of `taken` and refuses one to each of `refused`.
fn check_updates(
    device: &Device,
    source: AccelerationStructureBuildInputTriangles<'_>,
    taken: &[AccelerationStructureBuildInputTriangles<'_>],
    refused: &[(&str, AccelerationStructureBuildInputTriangles<'_>)],
) {
    let queue = device.queue().expect("the device has a queue");
    let flags = AccelerationStructureBuildFlags::ALLOW_UPDATE;
    let (structure, sizes, _build_scratch) = submit_build(
        device,
        &queue,
        AccelerationStructureBuildInputs::Triangles(&[source]),
        AccelerationStructureKind::BottomLevel,
        flags,
    );
    queue.wait_on_host().expect("the queue finishes the build");
    let update_scratch = scratch(device, sizes.update_scratch_size());
    let update = |encoder: &mut CommandEncoder, geometry| {
        encoder.build_acceleration_structure(
            &AccelerationStructureBuildDesc::new(
                &structure,
                AccelerationStructureBuildInputs::Triangles(&[geometry]),
                &update_scratch,
            )
            .with_flags(flags)
            .with_mode(AccelerationStructureBuildMode::Update { source: &structure }),
        )
    };
    for geometry in taken {
        submit(&queue, |encoder| {
            update(encoder, *geometry).expect("the update records");
            encoder.global_barrier();
        });
    }
    for (what, geometry) in refused {
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        assert_refused(
            update(&mut encoder, *geometry),
            ErrorKind::InvalidArgument,
            Operation::BuildAccelerationStructure,
            what,
        );
    }
}

/// Checks that a submission refuses rays of a pipeline without the flag of
/// micromaps against a structure that links one.
pub(crate) fn check_a_pipeline_without_the_flag(device: &Device) {
    let queue = device.queue().expect("the device has a queue");
    let data = data(device);
    let micromap = built_micromap(device, &MicromapBuildDesc::from_data(&data));
    let link = OpacityMicromapLinkData::linear(&data, 0, 4).expect("the entries exist");
    let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
    let top = top(device, &linked(device, link), NO_FLAGS);
    let (pipeline, table) = portable::pipeline_and_table(device);
    let origins = shader_buffer(device, &[0; 12]);
    let results = float_buffer(device, &[7.0; 6]);
    let commands = record(&queue, |encoder| {
        record_rays(encoder, (&pipeline, &table, 0), [1, 1, 1], |root| {
            portable::set_trace(root, (&origins, &results), &top, (0xFF, 0))
        });
    });
    let error = assert_refused(
        queue.submit([commands]),
        ErrorKind::InvalidArgument,
        Operation::Submit,
        "a pipeline without the flag",
    );
    assert!(error.to_string().contains("OPACITY_MICROMAPS"), "{error}");
    assert_eq!(read(device, &results), [7.0; 6]);
}

fn set_trace(
    root: &mut ShaderObject<'_>,
    (origins, results): (&Buffer, &Buffer),
    structure: &AccelerationStructure,
) -> slang_rhi::Result<()> {
    set_buffer(root, "origins", origins)?;
    set_buffer(root, "results", results)?;
    set_scene(root, structure)
}

/// The buffers of the origins of [`RAYS`], moved by `distance` along x, and of
/// the results.
fn ray_buffers(device: &Device, distance: f32) -> (Buffer, Buffer) {
    let origins: Vec<f32> = RAYS.iter().flat_map(|[x, y]| [x + distance, *y]).collect();
    (
        shader_buffer(device, &bytes(&origins)),
        float_buffer(device, &[7.0; 3 * RAYS.len()]),
    )
}

fn ray_count() -> u32 {
    u32::try_from(RAYS.len()).expect("a few rays")
}

/// The pipeline of [`PROGRAM`] and its shader table.
fn pipeline_and_table(device: &Device) -> (RayTracingPipeline, ShaderTable) {
    pipeline_and_table_from(
        device,
        ("micromap", PROGRAM),
        RayTracingPipelineFlags::OPACITY_MICROMAPS,
    )
}

/// The pipeline of the module `name` with the entry points of [`PROGRAM`] and
/// the flags `flags`, with its shader table.
fn pipeline_and_table_from(
    device: &Device,
    (name, source): (&str, &str),
    flags: RayTracingPipelineFlags,
) -> (RayTracingPipeline, ShaderTable) {
    let linked = link_all(device.slang_session(), name, source, &ENTRY_POINTS);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let groups = [HitGroupDesc::new("triangles")
        .with_closest_hit("closestHit")
        .with_any_hit("anyHit")];
    let sizes = RayTracingSizes {
        max_payload_size: 12,
        max_attribute_size: 8,
    };
    pipeline_and_table_of(
        device,
        &program,
        &RayTracingPipelineDesc::new(&groups, sizes).with_flags(flags),
        &ShaderTableDesc::new(&["rayGen"])
            .with_miss(&["miss"])
            .with_hit_groups(&["triangles"]),
    )
}

/// Runs `check` with the rays of the pipeline of [`PROGRAM`].
pub(crate) fn with_pipeline(device: &Device, check: impl FnOnce(&Device, Trace<'_>)) {
    let (pipeline, table) = pipeline_and_table(device);
    check(device, &|structure, distance| {
        let (origins, results) = ray_buffers(device, distance);
        let queue = device.queue().expect("the device has a queue");
        let encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        run_rays(
            &queue,
            encoder,
            (&pipeline, &table, 0),
            [ray_count(), 1, 1],
            |root| set_trace(root, (&origins, &results), structure),
        );
        read(device, &results).as_chunks::<3>().0.to_vec()
    });
}

/// Runs `check` with the ray queries of the kernel [`QUERY`].
fn with_queries(device: &Device, check: impl FnOnce(&Device, Trace<'_>)) {
    let kernel: ComputePipeline = pipeline(device, "micromapQuery", QUERY);
    check(device, &|structure, distance| {
        let (origins, results) = ray_buffers(device, distance);
        run(device, &kernel, [ray_count(), 1, 1], |root| {
            set_trace(root, (&origins, &results), structure)
        });
        read(device, &results).as_chunks::<3>().0.to_vec()
    });
}

/// The device of the test `test` with its messages, or `None` with one line to
/// skip it without micromaps.
fn micromap_device(test: &str, needs: &[RayTracingFeature]) -> Option<(Device, Messages)> {
    let (device, messages) = ray_tracing_device(test, needs)?;
    has_micromaps(test, &device).then_some((device, messages))
}

/// Returns whether `device` has opacity micromaps, and prints that the test
/// `test` skips without them.
fn has_micromaps(test: &str, device: &Device) -> bool {
    let offered = device.info().opacity_micromaps();
    if !offered {
        let _ignored = writeln!(
            std::io::stderr(),
            "slang-rhi test of micromaps skipped: {test} needs opacity micromaps, which {} lacks",
            device.info().adapter_name()
        );
    }
    offered
}

/// Runs `check` on the device of the test `test` with ray queries.
fn check_queries(test: &str, check: impl FnOnce(&Device, Trace<'_>)) {
    if let Some((device, messages)) = micromap_device(test, NEEDS) {
        with_queries(&device, check);
        assert_eq!(messages.errors(), []);
    }
}

/// Runs `check` on the device of the test `test` with a ray tracing pipeline.
fn check_pipeline(test: &str, check: impl FnOnce(&Device, Trace<'_>)) {
    if let Some((device, messages)) = micromap_device(test, PIPELINE_NEEDS) {
        with_pipeline(&device, check);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
fn a_ray_query_meets_each_state_of_a_linear_link() {
    check_queries(
        "a_ray_query_meets_each_state_of_a_linear_link",
        check_linear_states,
    );
}

#[test]
fn a_ray_query_meets_each_state_of_an_indexed_link() {
    check_queries(
        "a_ray_query_meets_each_state_of_an_indexed_link",
        check_indexed_states,
    );
}

#[test]
fn a_ray_query_meets_the_states_of_raw_buffers() {
    check_queries(
        "a_ray_query_meets_the_states_of_raw_buffers",
        check_raw_buffers,
    );
}

#[test]
fn a_ray_query_meets_the_micromap_of_an_updated_copy_without_handles() {
    check_queries(
        "a_ray_query_meets_the_micromap_of_an_updated_copy_without_handles",
        check_lifetime,
    );
}

#[test]
fn a_pipeline_meets_each_state_of_a_linear_link() {
    check_pipeline(
        "a_pipeline_meets_each_state_of_a_linear_link",
        check_linear_states,
    );
}

#[test]
fn a_pipeline_meets_each_state_of_an_indexed_link() {
    check_pipeline(
        "a_pipeline_meets_each_state_of_an_indexed_link",
        check_indexed_states,
    );
}

#[test]
fn a_pipeline_meets_the_micromap_of_an_updated_copy_without_handles() {
    check_pipeline(
        "a_pipeline_meets_the_micromap_of_an_updated_copy_without_handles",
        check_lifetime,
    );
}

#[test]
fn each_invalid_build_and_link_of_a_micromap_is_refused() {
    let test = "each_invalid_build_and_link_of_a_micromap_is_refused";
    if let Some((device, messages)) = micromap_device(test, NEEDS) {
        check_refusals(&device);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
fn rays_of_a_pipeline_without_the_flag_of_micromaps_are_refused() {
    let test = "rays_of_a_pipeline_without_the_flag_of_micromaps_are_refused";
    if let Some((device, messages)) = micromap_device(test, PIPELINE_NEEDS) {
        check_a_pipeline_without_the_flag(&device);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
fn rays_meet_the_states_of_a_micromap_that_they_reach_only_through_a_handle() {
    let test = "rays_meet_the_states_of_a_micromap_that_they_reach_only_through_a_handle";
    let Some((device, messages)) = bindless_device(test, PIPELINE_NEEDS) else {
        return;
    };
    if !has_micromaps(test, &device) {
        return;
    }
    let data = data(&device);
    let micromap = built_micromap(&device, &MicromapBuildDesc::from_data(&data));
    let link = OpacityMicromapLinkData::linear(&data, 0, 4).expect("the entries exist");
    let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
    let scene = top(&device, &linked(&device, link), NO_FLAGS);
    let mut table = device
        .create_resource_table()
        .expect("the device creates a table");
    let handle = table
        .add_acceleration_structure(&scene)
        .expect("the structure joins the table");
    let source = PROGRAM.replace(
        "RaytracingAccelerationStructure scene;",
        "uniform DescriptorHandle<RaytracingAccelerationStructure> scene;",
    );
    let queue = device.queue().expect("the device has a queue");
    let (origins, results) = ray_buffers(&device, 0.0);
    let trace = |name: &str, flags| {
        let (pipeline, shaders) = pipeline_and_table_from(&device, (name, &source), flags);
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        let program = (&pipeline, &shaders, 0);
        record_rays(&mut encoder, program, [ray_count(), 1, 1], |root| {
            set_buffer(root, "origins", &origins)?;
            set_buffer(root, "results", &results)?;
            let offset = root.offset_of("scene")?;
            root.set_descriptor_handle(offset, &handle)
        });
        queue.submit([encoder.finish().expect("the encoder finishes")])
    };
    let error = assert_refused(
        trace("micromapWithoutFlag", RayTracingPipelineFlags::empty()),
        ErrorKind::InvalidArgument,
        Operation::Submit,
        "a pipeline without the flag",
    );
    assert!(error.to_string().contains("OPACITY_MICROMAPS"), "{error}");
    assert_eq!(read(&device, &results), [7.0; 3 * RAYS.len()]);

    trace(
        "micromapByHandle",
        RayTracingPipelineFlags::OPACITY_MICROMAPS,
    )
    .expect("the pipeline has the flag");
    queue.wait_on_host().expect("the queue finishes the work");
    let values = read(&device, &results);
    assert_states(values.as_chunks::<3>().0, &LINEAR, "through a handle");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_ray_tracing_device_without_micromaps_refuses_their_data() {
    let test = "a_ray_tracing_device_without_micromaps_refuses_their_data";
    let Some((device, messages)) = ray_tracing_device(test, NEEDS) else {
        return;
    };
    if device.info().opacity_micromaps() {
        assert_ne!(device.info().device_type(), DeviceType::D3d12);
        data(&device);
        return;
    }
    let queue = device.queue().expect("the device has a queue");
    let vertices = vertices(&device, 0.0);
    let bottom = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let forced = AccelerationStructureInstanceDesc::new(&bottom, IDENTITY)
        .with_flags(AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE);
    for (result, operation) in [
        (
            device.create_instance_buffer(&[forced]).map(drop),
            Operation::CreateInstanceBuffer,
        ),
        (
            MicromapData::new(&device, &ENTRIES).map(drop),
            Operation::CreateMicromapData,
        ),
        (
            device.create_micromap(256).map(drop),
            Operation::CreateMicromap,
        ),
        (
            device
                .create_buffer(&BufferDesc::new(8, BufferUsage::MICROMAP_BUILD_INPUT), None)
                .map(drop),
            Operation::CreateBuffer,
        ),
    ] {
        assert_refused(result, ErrorKind::Unsupported, operation, "no micromaps");
    }
    assert_eq!(messages.errors(), []);
}

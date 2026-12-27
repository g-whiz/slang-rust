//! The tests of the code that Slang generates for the shaders of spheres,
//! linear swept spheres, and opacity micromaps, which need no device. The
//! shaders of the tests of an adapter compile here too, so an error in one
//! shows on a machine without the feature.

use std::collections::BTreeSet;

use slang_compiler::{CompileTarget, GlobalSession, Session, Target};

use crate::common::link_all;
use crate::gpu::ray_tracing::{micromap, spheres};

const INTRINSICS: &str = r#"
[raypayload]
struct Payload
{
    float4 first : read(caller) : write(closesthit);
    float4 second : read(caller) : write(closesthit);
};

RWStructuredBuffer<float4> results;
RaytracingAccelerationStructure scene;

[shader("closesthit")]
void sphereHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.first = GetSpherePositionAndRadius();
    payload.second = float4(IsSphereHit() ? 1.0 : 0.0, 0.0, 0.0, 0.0);
}

[shader("closesthit")]
void strandHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    float2x4 ends = GetLssPositionsAndRadii();
    payload.first = ends[0];
    payload.second = IsLssHit() ? ends[1] : float4(0.0, 0.0, 0.0, 0.0);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void query(uint3 thread : SV_DispatchThreadID)
{
    RayDesc ray;
    ray.Origin = float3(0.0, 0.0, -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    if (query.CommittedIsSphereNV())
    {
        results[0] = query.CommittedSphereObjectPositionAndRadiusNV();
    }
    if (query.CommittedIsLssNV())
    {
        float2x4 ends = query.CommittedLssObjectPositionsAndRadiiNV();
        results[1] = ends[0];
        results[2] = ends[1];
    }
}
"#;

const OP_CAPABILITY: u32 = 17;
const OP_DECORATE: u32 = 71;
const DECORATION_BUILT_IN: u32 = 11;

/// `RayTracingSpheresGeometryNV` and `RayTracingLinearSweptSpheresGeometryNV`.
const CAPABILITIES: [u32; 2] = [5418, 5419];

/// `HitIsSphereNV`, `HitSpherePositionNV`, and `HitSphereRadiusNV`.
const SPHERE_BUILT_INS: [u32; 3] = [5359, 5361, 5420];

/// `HitIsLSSNV`, `HitLSSPositionsNV`, and `HitLSSRadiiNV`.
const STRAND_BUILT_INS: [u32; 3] = [5360, 5396, 5421];

/// `OpRayQueryGetIntersectionSpherePositionNV`, the same for the radius of a
/// sphere and for the positions and the radii of a strand,
/// `OpRayQueryIsSphereHitNV`, and `OpRayQueryIsLSSHitNV`.
const QUERY_OPERATIONS: [u32; 6] = [5427, 5428, 5429, 5430, 5438, 5439];

/// The codes of the entry points `entry_points` of `source` for `target`, in
/// their order.
fn codes(target: Target, name: &str, source: &str, entry_points: &[&str]) -> Vec<Vec<u8>> {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let session = Session::builder(&global)
        .target(target)
        .build()
        .expect("Slang creates a session");
    let linked = link_all(&session, name, source, entry_points);
    let target = session.target_index(0).expect("the session has a target");
    (0..entry_points.len())
        .map(|index| {
            linked
                .entry_point_code(index, target)
                .expect("Slang generates the code")
                .into_value()
                .as_bytes()
                .to_vec()
        })
        .collect()
}

fn spirv() -> Target {
    Target::new(CompileTarget::Spirv).profile("spirv_1_5")
}

/// What the tests read of a SPIR-V module.
struct Module {
    capabilities: BTreeSet<u32>,
    built_ins: BTreeSet<u32>,
    operations: BTreeSet<u32>,
}

impl Module {
    fn of(code: &[u8]) -> Self {
        let words: Vec<u32> = code
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        assert_eq!(words[0], 0x0723_0203, "the code is a SPIR-V module");
        let mut module = Self {
            capabilities: BTreeSet::new(),
            built_ins: BTreeSet::new(),
            operations: BTreeSet::new(),
        };
        let mut rest = &words[5..];
        while let Some(first) = rest.first() {
            let length = usize::try_from(first >> 16).expect("a short instruction");
            let (instruction, tail) = rest.split_at(length);
            let operation = first & 0xFFFF;
            module.operations.insert(operation);
            match *instruction {
                [_, capability] if operation == OP_CAPABILITY => {
                    module.capabilities.insert(capability);
                }
                [_, _, DECORATION_BUILT_IN, built_in] if operation == OP_DECORATE => {
                    module.built_ins.insert(built_in);
                }
                _ => {}
            }
            rest = tail;
        }
        module
    }
}

#[test]
fn the_intrinsics_of_spheres_and_strands_give_their_spirv() {
    let codes = codes(
        spirv(),
        "intrinsics",
        INTRINSICS,
        &["sphereHit", "strandHit", "query"],
    );
    let [sphere, strand, query] = &codes[..] else {
        panic!("{} codes", codes.len());
    };
    for (what, code, built_ins, operations) in [
        ("a sphere", sphere, &SPHERE_BUILT_INS[..], &[][..]),
        ("a strand", strand, &STRAND_BUILT_INS, &[]),
        ("a ray query", query, &[], &QUERY_OPERATIONS),
    ] {
        let module = Module::of(code);
        for capability in CAPABILITIES {
            assert!(
                module.capabilities.contains(&capability),
                "{what}: {:?}",
                module.capabilities
            );
        }
        for built_in in built_ins {
            assert!(
                module.built_ins.contains(built_in),
                "{what}: {:?}",
                module.built_ins
            );
        }
        for operation in operations {
            assert!(
                module.operations.contains(operation),
                "{what}: {:?}",
                module.operations
            );
        }
    }
}

#[test]
fn the_shaders_of_the_tests_of_an_adapter_compile_to_spirv() {
    for (name, source, entry_points) in [
        ("spheres", spheres::PROGRAM, &spheres::ENTRY_POINTS[..]),
        ("micromap", micromap::PROGRAM, &micromap::ENTRY_POINTS),
        ("micromapQuery", micromap::QUERY, &["main"]),
    ] {
        for code in codes(spirv(), name, source, entry_points) {
            Module::of(&code);
        }
    }
}

#[test]
fn the_shaders_of_the_tests_of_an_adapter_compile_to_cuda_source() {
    for (name, source, entry_points, call) in [
        (
            "spheres",
            spheres::PROGRAM,
            &spheres::ENTRY_POINTS[..],
            "optixGetSpherePositionAndRadius",
        ),
        (
            "micromap",
            micromap::PROGRAM,
            &micromap::ENTRY_POINTS,
            "optixGetPrimitiveIndex",
        ),
    ] {
        let target = Target::new(CompileTarget::CudaSource);
        let texts: Vec<String> = codes(target, name, source, entry_points)
            .into_iter()
            .map(|code| String::from_utf8(code).expect("CUDA source is text"))
            .collect();
        assert!(texts.iter().any(|text| text.contains(call)), "{name}");
    }
}

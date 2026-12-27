use super::super::{HitGroup, Lists, check_lists};
use super::{BuiltInIntersection, RayTracingPipelineFlags, check_traced_geometry};
use crate::acceleration::{Needs, ReadUpdates};
use crate::call::{Argument, Attached, BoundTlas, Heap, Subject};
use crate::error::ErrorKind;
use crate::marshal::marshal;
use crate::resource_table::{Contents, Structure};

/// Returns lists that pass every check, with the hit groups `spheres`, which
/// has a closest-hit entry point, and `boxes`, which has an intersection entry
/// point as well.
fn lists(flags: RayTracingPipelineFlags, built_in: &[(&str, BuiltInIntersection)]) -> Lists {
    Lists {
        ray_generation: vec!["rayGen".to_owned()],
        hit_groups: vec![
            HitGroup::new("spheres").with_closest_hit("hit"),
            HitGroup::new("boxes")
                .with_closest_hit("hit")
                .with_intersection("box"),
        ],
        built_in_intersections: built_in
            .iter()
            .map(|(name, intersection)| ((*name).to_owned(), *intersection))
            .collect(),
        flags,
        max_payload_size: Some(16),
        max_attribute_size: Some(8),
        ..Lists::default()
    }
}

#[test]
fn a_built_in_intersection_needs_its_flag_and_a_hit_group_without_an_entry_point_for_it() {
    const NONE: RayTracingPipelineFlags = RayTracingPipelineFlags::empty();
    const SPHERES: RayTracingPipelineFlags = RayTracingPipelineFlags::SPHERES;
    const SWEPT: RayTracingPipelineFlags = RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES;
    check_lists(&lists(NONE, &[])).expect("no flag and no built-in intersection");
    for (flags, intersection) in [
        (SPHERES, BuiltInIntersection::Spheres),
        (SWEPT, BuiltInIntersection::LinearSweptSpheres),
        (
            RayTracingPipelineFlags::all(),
            BuiltInIntersection::LinearSweptSpheres,
        ),
    ] {
        check_lists(&lists(flags, &[("spheres", intersection)])).expect("the flag is set");
    }
    let cases = [
        (
            lists(SPHERES, &[("missing", BuiltInIntersection::Spheres)]),
            "`built_in_intersection` names the hit group `missing`, which the builder does not have",
        ),
        (
            lists(SPHERES, &[("boxes", BuiltInIntersection::Spheres)]),
            "the hit group `boxes` has the intersection entry point `box` and a built-in intersection, which exclude each other",
        ),
        (
            lists(SWEPT, &[("spheres", BuiltInIntersection::Spheres)]),
            "the hit group `spheres` has the built-in intersection Spheres, which needs the flag SPHERES, so set it with `flags`",
        ),
        (
            lists(
                SPHERES,
                &[("spheres", BuiltInIntersection::LinearSweptSpheres)],
            ),
            "the hit group `spheres` has the built-in intersection LinearSweptSpheres, which needs the flag LINEAR_SWEPT_SPHERES, so set it with `flags`",
        ),
        (
            lists(
                RayTracingPipelineFlags::all(),
                &[
                    ("spheres", BuiltInIntersection::Spheres),
                    ("spheres", BuiltInIntersection::LinearSweptSpheres),
                ],
            ),
            "`built_in_intersection` names the hit group `spheres` twice",
        ),
        (
            lists(RayTracingPipelineFlags::from_bits_retain(1 << 31), &[]),
            "`flags` is 0x80000000, with a bit that no flag of a ray tracing pipeline defines",
        ),
    ];
    for (lists, problem) in cases {
        let error = check_lists(&lists).expect_err("the lists are refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!("cannot create a ray tracing pipeline: {problem}")
        );
    }
}

#[test]
fn a_trace_is_refused_for_the_flags_that_the_bound_structure_needs_at_the_dispatch() {
    type Arg = Argument<(), (), (), (), ()>;
    let needs = Needs::default();
    let arguments: [(&str, Arg); 2] = [
        ("count", Argument::Value(marshal(&1_u32))),
        (
            "scene",
            Argument::Tlas(BoundTlas {
                handle: (),
                updates: ReadUpdates::default(),
                needs: needs.clone(),
                on_device: true,
            }),
        ),
    ];
    let heap = Heap {
        uses: true,
        tables: &[],
    };
    let check =
        |flags| check_traced_geometry(Subject::RayTracing("rayGen"), flags, &arguments, heap);
    check(RayTracingPipelineFlags::empty()).expect("triangles need no flag");
    needs.set(RayTracingPipelineFlags::SPHERES | RayTracingPipelineFlags::OPACITY_MICROMAPS);
    check(RayTracingPipelineFlags::all()).expect("the pipeline has every flag");
    for (flags, missing) in [
        (
            RayTracingPipelineFlags::empty(),
            "SPHERES | OPACITY_MICROMAPS",
        ),
        (RayTracingPipelineFlags::SPHERES, "OPACITY_MICROMAPS"),
        (
            RayTracingPipelineFlags::OPACITY_MICROMAPS
                | RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            "SPHERES",
        ),
    ] {
        let error = check(flags).expect_err("a flag is missing");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot trace rays with a ray tracing pipeline: the acceleration structure bound to the parameter `scene` of the ray tracing pipeline traced from `rayGen` holds geometry that needs {missing} of `RayTracingPipelineFlags`, which the pipeline lacks, so set it with `RayTracingPipelineBuilder::flags`"
            )
        );
    }
}

#[test]
fn a_trace_that_reads_the_heap_is_refused_for_the_flags_of_every_structure_in_its_tables() {
    type Arg = Argument<(), (), (), (), ()>;
    let needs = Needs::default();
    let table = |needs: &[&Needs]| Contents {
        structures: needs
            .iter()
            .map(|needs| Structure {
                needs: (*needs).clone(),
                ..Structure::default()
            })
            .collect(),
        ..Contents::default()
    };
    let contents = [table(&[]), table(&[&Needs::default(), &needs])];
    let tables = contents.each_ref().map(|contents| Attached {
        contents,
        on_device: true,
    });
    let check = |uses, flags| {
        let arguments: [(&str, Arg); 0] = [];
        let heap = Heap {
            uses,
            tables: &tables,
        };
        check_traced_geometry(Subject::RayTracing("rayGen"), flags, &arguments, heap)
    };
    let none = RayTracingPipelineFlags::empty();
    check(true, none).expect("triangles need no flag");
    needs.set(RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES);
    check(false, none).expect("the code reaches no entry");
    check(true, RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES).expect("the flag is set");
    for flags in [none, RayTracingPipelineFlags::SPHERES] {
        let error = check(true, flags).expect_err("a flag is missing");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            "cannot trace rays with a ray tracing pipeline: an acceleration structure in a resource table of the trace of the ray tracing pipeline traced from `rayGen` holds geometry that needs LINEAR_SWEPT_SPHERES of `RayTracingPipelineFlags`, which the pipeline lacks, so set it with `RayTracingPipelineBuilder::flags`"
        );
    }
}

fn assert_send_sync<T: Send + Sync + 'static>() {}

#[test]
fn the_flags_and_the_built_in_intersection_are_send_and_sync() {
    assert_send_sync::<RayTracingPipelineFlags>();
    assert_send_sync::<BuiltInIntersection>();
}

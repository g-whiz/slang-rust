use std::error::Error as StdError;

use slang_compiler::Diagnostics;

use super::{
    HitGroup, Limits, Lists, MAX_RAYS, check_lists, check_rays, ray_generation_index, select,
    usable,
};
use crate::call::Subject;
use crate::error::{Error, ErrorKind};
use crate::layout::{
    Binding, CompiledRayTracing, RayTracingLayout, RayTracingStage, Rejection, Resource, Usage,
};
use crate::render::{SlotKey, merge_keyed};

/// Returns one list of the lists of a builder.
type ListOf = fn(&mut Lists) -> &mut Vec<String>;

/// Changes the lists of a builder.
type Change = fn(&mut Lists);

/// Returns the lists of a builder with one ray generation entry point and
/// both sizes, which pass the checks of the lists.
fn lists() -> Lists {
    Lists {
        ray_generation: vec!["rayGen".to_owned()],
        max_payload_size: Some(16),
        max_attribute_size: Some(8),
        ..Lists::default()
    }
}

/// Returns the message of the error of `result`, after it checks that the
/// error has the kind `kind`.
fn refused<T: std::fmt::Debug>(result: Result<T, Error>, kind: ErrorKind) -> String {
    let error = result.expect_err("the check fails");
    assert_eq!(error.kind(), kind, "{error}");
    error.to_string()
}

fn record(name: &str, stage: RayTracingStage) -> CompiledRayTracing {
    CompiledRayTracing {
        name: name.to_owned(),
        stage,
        usable: Ok(RayTracingLayout {
            uses_heap: false,
            bindings: Vec::new(),
            structures: Vec::new(),
        }),
    }
}

/// The records of a module with an entry point of each stage, two ray
/// generation entry points, and two miss and two callable entry points.
fn records() -> Vec<CompiledRayTracing> {
    vec![
        record("rayGen", RayTracingStage::RayGeneration),
        record("rayGenSecond", RayTracingStage::RayGeneration),
        record("missPlain", RayTracingStage::Miss),
        record("missOther", RayTracingStage::Miss),
        record("addFive", RayTracingStage::Callable),
        record("addTen", RayTracingStage::Callable),
        record("hit", RayTracingStage::ClosestHit),
        record("skip", RayTracingStage::AnyHit),
        record("box", RayTracingStage::Intersection),
    ]
}

fn names(selected: &[&CompiledRayTracing]) -> Vec<String> {
    selected.iter().map(|record| record.name.clone()).collect()
}

#[test]
fn the_lists_of_a_builder_with_a_ray_generation_entry_point_and_both_sizes_pass() {
    let mut given = lists();
    given.max_recursion = 2;
    given.hit_groups = vec![HitGroup::new("triangles").with_closest_hit("hit")];
    assert_eq!(
        check_lists(&given).expect("the lists pass"),
        Limits {
            payload_size: 16,
            attribute_size: 8,
            recursion: 2,
        }
    );
    assert_eq!(check_lists(&lists()).expect("the lists pass").recursion, 1);
}

#[test]
fn the_lists_need_a_ray_generation_entry_point() {
    let mut given = lists();
    given.ray_generation.clear();
    assert_eq!(
        refused(check_lists(&given), ErrorKind::InvalidArgument),
        "cannot create a ray tracing pipeline: the builder has no ray generation entry point, so add one with `ray_generation`"
    );
}

#[test]
fn each_list_names_an_entry_point_once() {
    let cases: [(&str, ListOf); 3] = [
        ("ray_generation", |given| &mut given.ray_generation),
        ("miss", |given| &mut given.miss),
        ("callable", |given| &mut given.callable),
    ];
    for (setter, list) in cases {
        let mut given = lists();
        *list(&mut given) = vec!["twice".to_owned(), "twice".to_owned()];
        assert_eq!(
            refused(check_lists(&given), ErrorKind::InvalidArgument),
            format!("cannot create a ray tracing pipeline: `{setter}` names `twice` twice")
        );
    }
}

#[test]
fn each_hit_group_has_a_name_of_its_own_and_an_entry_point() {
    let cases = [
        (
            vec![
                HitGroup::new("group").with_closest_hit("hit"),
                HitGroup::new("group").with_any_hit("skip"),
            ],
            "two hit groups have the name `group`",
        ),
        (
            vec![HitGroup::new("").with_closest_hit("hit")],
            "a hit group has an empty name",
        ),
        (
            vec![HitGroup::new("bad\0name").with_closest_hit("hit")],
            "the name of the hit group `bad\\u{0}name` holds a NUL byte",
        ),
        (
            vec![HitGroup::new("empty")],
            "the hit group `empty` names no entry point, so give it a closest-hit, any-hit, or intersection entry point",
        ),
    ];
    for (groups, problem) in cases {
        let mut given = lists();
        given.hit_groups = groups;
        assert_eq!(
            refused(check_lists(&given), ErrorKind::InvalidArgument),
            format!("cannot create a ray tracing pipeline: {problem}")
        );
    }
}

#[test]
fn both_sizes_are_required() {
    let mut without_payload = lists();
    without_payload.max_payload_size = None;
    assert!(
        refused(check_lists(&without_payload), ErrorKind::InvalidArgument)
            .ends_with("the builder states no payload size, so call `max_payload_size`")
    );
    let mut without_attributes = lists();
    without_attributes.max_attribute_size = None;
    assert!(
        refused(check_lists(&without_attributes), ErrorKind::InvalidArgument).ends_with(
            "the builder states no size of hit attributes, so call `max_attribute_size`"
        )
    );
}

#[test]
fn the_payload_size_is_a_multiple_of_4_of_at_least_4() {
    for (size, passes) in [(0, false), (2, false), (4, true), (6, false), (1024, true)] {
        let mut given = lists();
        given.max_payload_size = Some(size);
        match check_lists(&given) {
            Ok(limits) => {
                assert!(passes, "{size} passes");
                assert_eq!(limits.payload_size, size);
            }
            Err(error) => {
                assert!(!passes, "{size} fails: {error}");
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert!(error.to_string().ends_with(&format!(
                    "`max_payload_size` is {size}, which is not a multiple of 4 of at least 4"
                )));
            }
        }
    }
}

#[test]
fn the_attribute_size_is_a_multiple_of_4_from_4_to_32() {
    for (size, passes) in [(0, false), (4, true), (6, false), (32, true), (36, false)] {
        let mut given = lists();
        given.max_attribute_size = Some(size);
        match check_lists(&given) {
            Ok(limits) => {
                assert!(passes, "{size} passes");
                assert_eq!(limits.attribute_size, size);
            }
            Err(error) => {
                assert!(!passes, "{size} fails: {error}");
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert!(error.to_string().ends_with(&format!(
                    "`max_attribute_size` is {size}, which is not a multiple of 4 from 4 to 32"
                )));
            }
        }
    }
}

#[test]
fn the_selection_names_each_entry_point_once_in_the_order_of_the_lists_and_hit_groups() {
    let mut given = lists();
    given.ray_generation.push("rayGenSecond".to_owned());
    given.miss = vec!["missOther".to_owned(), "missPlain".to_owned()];
    given.callable = vec!["addTen".to_owned()];
    given.hit_groups = vec![
        HitGroup::new("triangles")
            .with_closest_hit("hit")
            .with_any_hit("skip"),
        HitGroup::new("boxes")
            .with_closest_hit("hit")
            .with_intersection("box"),
    ];
    let records = records();
    assert_eq!(
        names(&select(&records, &given).expect("every name is an entry point")),
        [
            "rayGen",
            "rayGenSecond",
            "missOther",
            "missPlain",
            "addTen",
            "hit",
            "skip",
            "box"
        ]
    );
}

#[test]
fn the_selection_refuses_a_name_that_is_no_entry_point_of_its_stage() {
    let records = records();
    let cases: [(Change, &str); 6] = [
        (
            |given| given.ray_generation = vec!["missing".to_owned()],
            "the module has no ray generation entry point named `missing`",
        ),
        (
            |given| given.miss = vec!["rayGen".to_owned()],
            "the module has no miss entry point named `rayGen`",
        ),
        (
            |given| given.callable = vec!["hit".to_owned()],
            "the module has no callable entry point named `hit`",
        ),
        (
            |given| given.hit_groups = vec![HitGroup::new("group").with_closest_hit("skip")],
            "the module has no closest-hit entry point named `skip`",
        ),
        (
            |given| given.hit_groups = vec![HitGroup::new("group").with_any_hit("hit")],
            "the module has no any-hit entry point named `hit`",
        ),
        (
            |given| given.hit_groups = vec![HitGroup::new("group").with_intersection("hit")],
            "the module has no intersection entry point named `hit`",
        ),
    ];
    for (change, problem) in cases {
        let mut given = lists();
        change(&mut given);
        assert_eq!(
            refused(select(&records, &given), ErrorKind::NotFound),
            format!("cannot create a ray tracing pipeline: {problem}")
        );
    }
}

#[test]
fn the_selection_refuses_a_hit_group_with_the_name_of_an_entry_point_of_the_pipeline() {
    let records = records();
    let mut given = lists();
    given.hit_groups = vec![HitGroup::new("rayGen").with_closest_hit("hit")];
    assert_eq!(
        refused(select(&records, &given), ErrorKind::InvalidArgument),
        "cannot create a ray tracing pipeline: the hit group `rayGen` has the name of an entry point of the pipeline, so give it another name"
    );
    let mut unnamed = lists();
    unnamed.hit_groups = vec![HitGroup::new("addFive").with_closest_hit("hit")];
    assert_eq!(
        names(&select(&records, &unnamed).expect("the pipeline has no entry point `addFive`")),
        ["rayGen", "hit"]
    );
}

#[test]
fn a_rejected_entry_point_fails_with_its_kind_detail_and_messages() {
    let mut rejected = record("bad", RayTracingStage::RayGeneration);
    rejected.usable = Err(Rejection {
        kind: ErrorKind::Compile,
        detail: "Slang failed on the ray generation entry point `bad`".to_owned(),
        diagnostics: Diagnostics::new("error 30019: an expression".to_owned()),
    });
    let good = record("rayGen", RayTracingStage::RayGeneration);
    let error = usable(&[&good, &rejected]).expect_err("the rejected entry point fails");
    assert_eq!(error.kind(), ErrorKind::Compile);
    assert_eq!(
        error.to_string(),
        "cannot create a ray tracing pipeline: Slang failed on the ray generation entry point `bad`:
error 30019: an expression"
    );
    assert_eq!(error.diagnostics().as_str(), "error 30019: an expression");
    assert!(StdError::source(&error).is_none());
    assert_eq!(
        usable(&[&good]).expect("the entry point is usable").len(),
        1
    );
}

#[test]
fn the_bindings_of_the_entry_points_merge_into_one_used_by_any_of_them() {
    let binding = |path: &str, index: u32, usage: Usage| Binding {
        path: path.to_owned(),
        set: 0,
        index,
        usage,
        resource: Resource::AccelerationStructure,
    };
    let ray_generation = [
        binding("scene", 0, Usage::Used),
        binding("spare", 1, Usage::Unused),
    ];
    let hit = [
        binding("scene", 0, Usage::Unused),
        binding("spare", 1, Usage::Unused),
    ];
    let keys = |bindings: &[Binding]| bindings.iter().map(SlotKey::of).collect::<Vec<_>>();
    let merged = merge_keyed(
        [
            (ray_generation.as_slice(), keys(&ray_generation), true),
            (hit.as_slice(), keys(&hit), true),
        ],
        |problem| Error::new(ErrorKind::UnsupportedParameter, "merge").with_detail(problem),
    )
    .expect("the bindings merge");
    let usages: Vec<(String, Usage, bool)> = merged
        .into_iter()
        .map(|(binding, used, _)| (binding.path, binding.usage, used))
        .collect();
    assert_eq!(
        usages,
        [
            ("scene".to_owned(), Usage::Used, true),
            ("spare".to_owned(), Usage::Unused, false),
        ]
    );
    let other = [binding("other", 0, Usage::Used)];
    let conflict = merge_keyed(
        [
            (ray_generation.as_slice(), keys(&ray_generation), true),
            (other.as_slice(), keys(&other), true),
        ],
        |problem| Error::new(ErrorKind::UnsupportedParameter, "merge").with_detail(problem),
    );
    assert_eq!(
        refused(conflict, ErrorKind::UnsupportedParameter),
        "cannot merge: Slang reports the parameters `scene` and `other` at set 0, binding 0 with different layouts"
    );
}

#[test]
fn a_trace_names_a_ray_generation_entry_point_of_the_pipeline_by_its_position() {
    let pipeline = ["rayGen".to_owned(), "rayGenSecond".to_owned()];
    assert_eq!(
        ray_generation_index("rayGen", &pipeline).expect("a position"),
        0
    );
    assert_eq!(
        ray_generation_index("rayGenSecond", &pipeline).expect("a position"),
        1
    );
    assert_eq!(
        refused(ray_generation_index("miss", &pipeline), ErrorKind::NotFound),
        "cannot trace rays with a ray tracing pipeline: the pipeline has no ray generation entry point named `miss`"
    );
}

#[test]
fn a_dispatch_of_rays_stays_within_each_extent_and_the_largest_number_of_rays() {
    let subject = Subject::RayTracing("rayGen");
    let limits = [1 << 20, 1 << 10, 64];
    for size in [
        [0, 0, 0],
        [1 << 20, 1, 1],
        [1 << 16, 1 << 10, 1],
        [1, 1, 64],
    ] {
        check_rays(subject, size, limits).unwrap_or_else(|error| panic!("{size:?}: {error}"));
    }
    for (size, axis, extent, limit) in [
        ([(1 << 20) + 1, 1, 1], "x", (1 << 20) + 1, 1 << 20),
        ([1, (1 << 10) + 1, 1], "y", (1 << 10) + 1, 1 << 10),
        ([1, 1, 65], "z", 65, 64),
    ] {
        assert_eq!(
            refused(
                check_rays(subject, size, limits),
                ErrorKind::InvalidArgument
            ),
            format!(
                "cannot trace rays with a ray tracing pipeline: the trace of the ray tracing pipeline traced from `rayGen` dispatches {extent} rays along the {axis} axis, and the device allows {limit}"
            )
        );
    }
    let wide = [u64::from(u32::MAX); 3];
    check_rays(subject, [1 << 26, 1, 1], wide).expect("2^26 rays pass");
    for size in [[1 << 26, 2, 1], [1 << 13, 1 << 13, 2], [u32::MAX; 3]] {
        let [x, y, z] = size;
        assert_eq!(
            refused(check_rays(subject, size, wide), ErrorKind::InvalidArgument),
            format!(
                "cannot trace rays with a ray tracing pipeline: the trace of the ray tracing pipeline traced from `rayGen` dispatches {x} by {y} by {z} rays, more than the {MAX_RAYS} rays of one dispatch"
            )
        );
    }
}

#[test]
fn a_hit_group_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<HitGroup>();
}

#[test]
fn the_selection_refuses_one_name_in_two_stages() {
    let records = [
        record("rayGen", RayTracingStage::RayGeneration),
        record("shade", RayTracingStage::Miss),
        record("shade", RayTracingStage::ClosestHit),
    ];
    let mut given = lists();
    given.miss = vec!["shade".to_owned()];
    given.hit_groups = vec![HitGroup::new("group").with_closest_hit("shade")];
    assert_eq!(
        refused(select(&records, &given), ErrorKind::InvalidArgument),
        "cannot create a ray tracing pipeline: the pipeline names `shade` as a miss entry point and as a closest-hit entry point, and a pipeline takes each name once, because Direct3D 12 and slang-rhi find an entry point by its name alone"
    );
    let mut one_stage = lists();
    one_stage.hit_groups = vec![HitGroup::new("group").with_closest_hit("shade")];
    let selected = select(&records, &one_stage).expect("one stage of the name is selected");
    assert_eq!(
        selected
            .iter()
            .map(|record| (record.stage, record.name.as_str()))
            .collect::<Vec<_>>(),
        [
            (RayTracingStage::RayGeneration, "rayGen"),
            (RayTracingStage::ClosestHit, "shade"),
        ]
    );
}

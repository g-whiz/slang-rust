use slang_compiler::{CompileTarget, Component, EntryPoint, GlobalSession, Session, Target};

use super::super::{address_rejection, ray_tracing_entry_points, reject_stored};
use crate::error::{Error, ErrorKind};
use crate::layout::{
    Messages, RayTracingEntry, RayTracingStage, Role, UsageSource, link_components, walk_program,
};

/// Two entry points of ray tracing stages, and one with a `uniform` parameter,
/// which the walk refuses.
const ENTRY_POINTS: &str = r#"
struct Held { StructuredBuffer<float> values; };
struct Payload { float value; };
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void cast() {}

[shader("miss")]
void missed(inout Payload payload) { payload.value = 0.0; }

[shader("raygeneration")]
void scaled(uniform float scale) {}
"#;

/// Returns the walk of the entry points of [`ENTRY_POINTS`] beside the global
/// parameter `global` for the target of OptiX, once [`reject_stored`] has read
/// it. The walk generates no code, which would need the CUDA toolkit.
fn walked(global: &str) -> Vec<RayTracingEntry> {
    let slang = GlobalSession::new().expect("a global session");
    let session = Session::builder(&slang)
        .target(Target::new(CompileTarget::Ptx))
        .build()
        .expect("a session");
    let source = format!("{ENTRY_POINTS}{global}");
    let module = session
        .load_module_from_source("traced", "traced.slang", &source)
        .expect("the module compiles")
        .into_value();
    let entry_points = module
        .entry_points()
        .expect("the entry points")
        .collect::<slang_compiler::Result<Vec<EntryPoint>>>()
        .expect("each entry point");
    let components: Vec<Component<'_>> = [Component::Module(&module)]
        .into_iter()
        .chain(entry_points.iter().map(Component::EntryPoint))
        .collect();
    let messages = Messages::default();
    let program = link_components(&session, &components, &messages).expect("the program");
    let target = session.target_index(0).expect("the target");
    let usage = UsageSource::ReflectionOnly;
    let mut walked = Vec::new();
    walk_program(
        &program,
        target,
        usage,
        |_, _| Ok(()),
        |_, _, _| (),
        Some((usage, &mut walked)),
        &messages,
    )
    .expect("the walk");
    reject_stored(&mut walked, |index, role, subject| {
        address_rejection(&program, index, role, subject)
    });
    walked
}

#[test]
fn a_resource_in_memory_makes_each_usable_ray_tracing_record_a_rejection() {
    let (usable, records) = ray_tracing_entry_points(walked("ParameterBlock<Held> held;"));
    let usable: Vec<&str> = usable.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(usable, ["cast", "missed"], "{records:?}");
    let [_, _, refused] = records.as_slice() else {
        panic!("three records in {records:?}");
    };

    let (usable, records) = ray_tracing_entry_points(walked("StructuredBuffer<Held> held;"));
    assert_eq!(usable.len(), 0, "{records:?}");
    let [cast, missed, still_refused] = records.as_slice() else {
        panic!("three records in {records:?}");
    };
    assert_eq!(still_refused, refused);
    for (record, noun) in [
        (cast, "ray generation entry point"),
        (missed, "miss entry point"),
    ] {
        let rejection = record.usable.as_ref().expect_err("the record is refused");
        assert_eq!(rejection.kind, ErrorKind::UnsupportedParameter);
        let start = format!(
            "the parameter `held` of the {noun} `{}` leads to memory that holds a structured buffer in the field `values` of the type `Held`, ",
            record.name
        );
        let detail = &rejection.detail;
        assert!(
            detail.starts_with(&start),
            "`{detail}` starts with `{start}`"
        );
    }
}

#[test]
fn a_failed_search_makes_only_its_own_ray_tracing_record_a_rejection() {
    let mut walked = walked("ParameterBlock<Held> held;");
    reject_stored(&mut walked, |_, role, _| match role {
        Role::RayTracing(RayTracingStage::Miss) => {
            Err(Error::new(ErrorKind::Compile, "load a Slang module")
                .with_detail("no name".to_owned()))
        }
        _ => Ok(None),
    });
    let (usable, records) = ray_tracing_entry_points(walked);
    let usable: Vec<&str> = usable.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(usable, ["cast"], "{records:?}");
    let rejection = records.iter().find(|record| record.name == "missed");
    let rejection = rejection.and_then(|record| record.usable.as_ref().err());
    let rejection = rejection.expect("the record of the failed search is refused");
    assert_eq!(rejection.kind, ErrorKind::Compile);
    assert!(rejection.detail.contains("no name"), "{}", rejection.detail);
}

//! The generated bindings of a Slang file that a program links with a module
//! of its user.

use slango::{
    Buffer, Device, DispatchArguments, ErrorKind, IndirectPromise, LinkModule, LinkOptions,
    LinkSession, Module, Specialization,
};

use crate::common::device;

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps its padding private"
)]
mod bindings {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/linking.slang"
    );
}

const USER: &str = r"
import linking;
import link_tints;

export public struct Tint : ITint { public float tint(float value) { return value * 3.0; } }

public struct Shifted : ITint { public float tint(float value) { return value + 0.5; } }
";

/// A module that replaces the element of the buffer `samples` with one of the
/// same layout.
const DIFFERENCE: &str = r"
import linking;

export public struct Sample : ISample
{
    public float first;
    public float second;

    public float sum() { return first - second; }
}
";

/// A module that replaces the element of the buffer `samples` with a larger
/// one.
const WIDE: &str = r"
import linking;

export public struct Sample : ISample
{
    public float first;
    public float second;
    public float third;

    public float sum() { return first + second + third; }
}
";

/// Links the modules of the bindings with `user`, the source of a module of a
/// user.
fn linked(session: &LinkSession, user: &str, options: &LinkOptions) -> slango::Result<Module> {
    let mut modules = bindings::Shader::link_modules(session)?;
    let names: Vec<_> = modules.iter().map(LinkModule::name).collect();
    assert_eq!(names, ["link_tints", "linking"]);
    modules.push(session.load_from_source("user", user)?);
    let modules: Vec<_> = modules.iter().collect();
    session.link(&modules, options)
}

fn tinted(device: &Device, shader: &bindings::Shader) -> slango::Result<Vec<f32>> {
    let values = Buffer::from_slice(device, &[1.0_f32, 2.0, 3.0])?;
    let args = bindings::TintValuesArgs {
        values: &values,
        samples: &Buffer::zeroed(device, 1)?,
        sums: &Buffer::zeroed(device, 1)?,
    };
    shader.tint_values()?.dispatch(&args, [3, 1, 1])?;
    values.read()
}

fn tinted_with(device: &Device, module: &Module) -> slango::Result<Vec<f32>> {
    let values = Buffer::from_slice(device, &[1.0_f32, 2.0, 3.0])?;
    module
        .kernel("tintWith")?
        .call()
        .bind("values", &values)
        .dispatch([3, 1, 1])?;
    values.read()
}

#[test]
fn typed_kernels_run_the_code_of_a_module_that_a_user_wrote() -> slango::Result<()> {
    let device = device();
    let embedded = bindings::Shader::load(&device)?;
    assert_eq!(tinted(&device, &embedded)?, [1.0, 2.0, 3.0]);

    let session = LinkSession::new(&device)?;
    let options =
        LinkOptions::new().with_specialization(Specialization::new("tintWith", ["Shifted"]));
    let shader = bindings::Shader::from_module(linked(&session, USER, &options)?);
    assert_eq!(tinted(&device, &shader)?, [3.0, 6.0, 9.0]);
    assert_eq!(tinted_with(&device, shader.module())?, [1.5, 2.5, 3.5]);
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "only an unsafe function creates the promise of an indirect command"
)]
#[test]
fn a_typed_kernel_with_the_code_of_a_user_records_into_a_batch() -> slango::Result<()> {
    let device = device();
    let module = linked(&LinkSession::new(&device)?, USER, &LinkOptions::new())?;
    let shader = bindings::Shader::from_module(module);
    let values = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0])?;
    let args = bindings::TintValuesArgs {
        values: &values,
        samples: &Buffer::zeroed(&device, 1)?,
        sums: &Buffer::zeroed(&device, 1)?,
    };
    let counts = DispatchArguments {
        thread_groups: [2, 1, 1],
    };
    let counts = Buffer::from_slice(&device, &[counts])?;
    // SAFETY: the one command that gets the promise reads the counts
    // [2, 1, 1], which every device allows and nothing overwrites, and runs
    // `tintValues`, whose code does not use the buffer of the counts.
    let promise = unsafe { IndirectPromise::new() };

    let tint = shader.tint_values()?;
    let mut batch = device.batch()?;
    tint.record(&mut batch, &args, [3, 1, 1])?;
    tint.record_indirect(&mut batch, &args, &counts, 0, promise)?;
    assert_eq!(values.read()?, [1.0, 2.0, 3.0]);
    batch.submit()?;
    assert_eq!(values.read()?, [9.0, 18.0, 9.0]);
    Ok(())
}

#[test]
fn a_typed_kernel_refuses_a_buffer_whose_element_a_link_gave_another_layout() -> slango::Result<()>
{
    let device = device();
    let sums = |shader: &bindings::Shader| {
        let samples =
            [(1.0, 0.5), (4.0, 2.0)].map(|(first, second)| bindings::Pair::new(first, second));
        let samples = Buffer::from_slice(&device, &samples)?;
        let sums = Buffer::<f32>::zeroed(&device, 2)?;
        let args = bindings::AddSamplesArgs {
            values: &Buffer::zeroed(&device, 1)?,
            samples: &samples,
            sums: &sums,
        };
        shader.add_samples()?.dispatch(&args, [2, 1, 1])?;
        sums.read()
    };
    assert_eq!(sums(&bindings::Shader::load(&device)?)?, [1.5, 6.0]);

    let options = LinkOptions::new();
    let same = linked(&LinkSession::new(&device)?, DIFFERENCE, &options)?;
    assert_eq!(sums(&bindings::Shader::from_module(same))?, [0.5, 2.0]);

    let wide = linked(&LinkSession::new(&device)?, WIDE, &options)?;
    let error = sums(&bindings::Shader::from_module(wide)).expect_err("the element has 12 bytes");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error:?}");
    let text = error.to_string();
    assert!(text.contains("`samples`"), "{text}");
    assert!(text.contains("12"), "{text}");
    Ok(())
}

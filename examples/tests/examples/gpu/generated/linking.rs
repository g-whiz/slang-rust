//! The generated bindings of a Slang file that a program links with a module
//! of its user.

use slango::{Buffer, Device, LinkOptions, LinkSession, Module, Specialization};

use crate::common::device;

mod bindings {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/linking.slang"
    );
}

const USER: &str = r"
import linking;

export public struct Tint : ITint { public float tint(float value) { return value * 3.0; } }

public struct Shifted : ITint { public float tint(float value) { return value + 0.5; } }
";

fn tinted(device: &Device, shader: &bindings::Shader) -> slango::Result<Vec<f32>> {
    let values = Buffer::from_slice(device, &[1.0_f32, 2.0, 3.0])?;
    let args = bindings::TintValuesArgs { values: &values };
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
    let mut modules = bindings::Shader::link_modules(&session)?;
    modules.push(session.load_from_source("user", USER)?);
    let modules: Vec<_> = modules.iter().collect();
    let options =
        LinkOptions::new().with_specialization(Specialization::new("tintWith", ["Shifted"]));
    let shader = bindings::Shader::from_module(session.link(&modules, &options)?);
    assert_eq!(tinted(&device, &shader)?, [3.0, 6.0, 9.0]);
    assert_eq!(tinted_with(&device, shader.module())?, [1.5, 2.5, 3.5]);
    Ok(())
}

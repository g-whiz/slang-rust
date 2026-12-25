use slango::{Buffer, Device, DeviceOptions};

use particles::{Motion, Particle, Step, Wind};

use crate::bindings::saxpy;

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps its padding private"
)]
mod particles {
    slango_macros::shader!("shaders/particles.slang");
}

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps its padding private"
)]
mod float_fields {
    slango_macros::shader!("shaders/float-fields.slang");
}

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps its padding private"
)]
mod int_fields {
    slango_macros::shader!("shaders/int-fields.slang");
}

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps a private field of zero size"
)]
mod wide_vector {
    slango_macros::shader!("shaders/wide-vector.slang");
}

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps its padding private"
)]
mod narrow_vector {
    slango_macros::shader!("shaders/narrow-vector.slang");
}

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps a private field of zero size"
)]
mod names {
    slango_macros::shader!("shaders/names.slang");
}

mod includes {
    slango_macros::shader!("shaders/includes.slang");
}

mod ray_tracing {
    slango_macros::shader!("shaders/ray-tracing.slang");
}

fn inputs(count: u16) -> (Vec<f32>, Vec<f32>) {
    let x = (0..count).map(f32::from).collect();
    let y = (0..count)
        .map(|index| f32::from(index) * 0.5 + 1.0)
        .collect();
    (x, y)
}

fn saxpy_on_the_cpu(a: f32, x: &[f32], y: &[f32]) -> Vec<f32> {
    x.iter().zip(y).map(|(x, y)| a * x + y).collect()
}

#[test]
fn saxpy_through_the_bindings_gives_the_results_computed_on_the_cpu() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let shader = saxpy::Shader::load(&device)?;
    let (x, y) = inputs(1000);
    let x_buffer = Buffer::from_slice(&device, &x)?;
    let y_buffer = Buffer::from_slice(&device, &y)?;
    let result = Buffer::<f32>::zeroed(&device, 1000)?;
    let args = saxpy::SaxpyArgs {
        a: 2.5,
        count: 1000,
        x: &x_buffer,
        y: &y_buffer,
        result: &result,
    };
    shader.saxpy()?.dispatch(&args, [1000, 1, 1])?;
    assert_eq!(result.read()?, saxpy_on_the_cpu(2.5, &x, &y));
    Ok(())
}

#[test]
fn saxpy_on_thread_groups_stops_at_the_count() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let shader = saxpy::Shader::load(&device)?;
    let (x, y) = inputs(200);
    let x_buffer = Buffer::from_slice(&device, &x)?;
    let y_buffer = Buffer::from_slice(&device, &y)?;
    let result = Buffer::from_slice(&device, &[-1.0_f32; 200])?;
    let args = saxpy::SaxpyArgs {
        a: -3.0,
        count: 130,
        x: &x_buffer,
        y: &y_buffer,
        result: &result,
    };
    shader.saxpy()?.dispatch_groups(&args, [3, 1, 1])?;
    let mut expected = saxpy_on_the_cpu(-3.0, &x[..130], &y[..130]);
    expected.resize(200, -1.0);
    assert_eq!(result.read()?, expected);
    assert_eq!(shader.saxpy()?.kernel().name(), "saxpy");
    assert!(shader.module().kernel("saxpy").is_ok());
    Ok(())
}

#[test]
fn names_in_capitals_and_with_acronyms_reach_the_items_of_the_shader() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let shader = names::Shader::load(&device)?;
    let cell_buffer = Buffer::from_slice(&device, &[names::HdrCell::new(2.0, 1.0); 4])?;
    let args = names::CsMainArgs {
        cell_buffer: &cell_buffer,
        g_hdr_gain: 1.5,
    };
    shader.cs_main()?.dispatch(&args, [4, 1, 1])?;
    let cells: Vec<(f32, f32)> = cell_buffer
        .read()?
        .iter()
        .map(|cell| (cell.g_hdr_scale, cell.r#type))
        .collect();
    assert_eq!(cells, [(3.0, 2.0); 4]);
    Ok(())
}

#[test]
fn a_shader_that_includes_files_runs_with_the_feature_wgpu() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let shader = includes::Shader::load(&device)?;
    let data = Buffer::from_slice(&device, &[0.0_f32, 1.0, 2.0, 3.0])?;
    shader
        .raise()?
        .dispatch(&includes::RaiseArgs { data: &data }, [4, 1, 1])?;
    assert_eq!(data.read()?, [2.0, 4.0, 6.0, 8.0]);
    Ok(())
}

fn particle(index: u16) -> Particle {
    let at = f32::from(index);
    Particle::new(
        [at, -at, 0.5 * at],
        1.0 + f32::from(index % 3),
        Motion::new(
            [0.125 * f32::from(index % 8), -0.25],
            0.25 * f32::from(index % 4),
        ),
        u32::from(index),
    )
}

/// Advances a particle as the kernel `advance` does, with values that every
/// adapter computes exactly, with or without fused multiply-adds.
fn advanced_on_the_cpu(particle: Particle, index: u32, step: &Step, boost: &Motion) -> Particle {
    let Particle {
        position: [x, y, z],
        mass,
        motion,
        id,
        ..
    } = particle;
    let factor = 1.0 - motion.drag * boost.drag;
    let [vx, vy] = [0, 1].map(|axis| {
        (motion.velocity[axis] + (step.wind.force[axis] + boost.velocity[axis]) * step.dt) * factor
    });
    Particle::new(
        [x + vx * step.dt, y + vy * step.dt, z + mass],
        mass * 2.0,
        Motion::new([vx, vy], motion.drag),
        id * 3 + index,
    )
}

#[test]
fn a_kernel_over_a_buffer_of_a_generated_struct_gives_the_results_computed_on_the_cpu()
-> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let shader = particles::Shader::load(&device)?;
    let initial: Vec<Particle> = (0..100).map(particle).collect();
    let buffer = Buffer::from_slice(&device, &initial)?;
    let args = particles::AdvanceArgs {
        particles: &buffer,
        step: Step::new(0.5, Wind::new([0.25, -0.5])),
        boost: Motion::new([1.0, 0.5], 0.5),
        count: 90,
    };
    shader.advance()?.dispatch(&args, [100, 1, 1])?;
    let expected: Vec<Particle> = initial
        .iter()
        .zip(0..)
        .map(|(particle, index)| {
            if index < 90 {
                advanced_on_the_cpu(*particle, index, &args.step, &args.boost)
            } else {
                *particle
            }
        })
        .collect();
    assert_eq!(buffer.read()?, expected);
    Ok(())
}

#[test]
fn a_buffer_of_a_struct_binds_only_where_each_field_has_the_same_type() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let floats = float_fields::Shader::load(&device)?;
    let ints = int_fields::Shader::load(&device)?;
    let item = float_fields::Item::new([2.5, 0.0, 0.0], 0.0);
    let buffer = Buffer::from_slice(&device, &[item])?;
    let error = ints
        .step()?
        .kernel()
        .call()
        .bind("items", &buffer)
        .dispatch([1, 1, 1])
        .expect_err("an int3 field does not hold a float3");
    assert_eq!(error.kind(), slango::ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the parameter `items` of the kernel `step` has elements of the structure `Item` with the field `a` of the Slang type `int3`, and the bound buffer has elements of the Rust struct `Item` with that field of the Slang type `float3`"
    );
    assert_eq!(buffer.read()?, [item]);
    floats
        .step()?
        .dispatch(&float_fields::StepArgs { items: &buffer }, [1, 1, 1])?;
    assert_eq!(
        buffer.read()?,
        [float_fields::Item::new([2.5, 0.0, 0.0], 3.5)]
    );
    Ok(())
}

#[test]
fn a_buffer_of_a_struct_with_a_wider_vector_of_the_same_stride_does_not_bind() -> slango::Result<()>
{
    let device = Device::new(&DeviceOptions::default())?;
    let narrow = narrow_vector::Shader::load(&device)?;
    let wide = wide_vector::Wide::new([1.0, 2.0, 3.0, 4.0]);
    let buffer = Buffer::from_slice(&device, &[wide])?;
    let error = narrow
        .step()?
        .kernel()
        .call()
        .bind("items", &buffer)
        .dispatch([1, 1, 1])
        .expect_err("a float3 field does not hold a float4");
    assert_eq!(error.kind(), slango::ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the parameter `items` of the kernel `step` has elements of the structure `Narrow` with the field `a` of the Slang type `float3`, and the bound buffer has elements of the Rust struct `Wide` with that field of the Slang type `float4`"
    );
    assert_eq!(buffer.read()?, [wide]);
    Ok(())
}

#[test]
fn a_file_with_an_acceleration_structure_runs_each_kernel_that_does_not_use_it()
-> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let shader = ray_tracing::Shader::load(&device)?;
    let results = Buffer::from_slice(&device, &[1.0_f32, 2.0, -4.0, 0.5])?;
    let args = ray_tracing::ScaleResultsArgs {
        results: &results,
        scale: 2.5,
    };
    shader.scale_results()?.dispatch(&args, [4, 1, 1])?;
    assert_eq!(results.read()?, [2.5, 5.0, -10.0, 1.25]);
    let error = shader
        .module()
        .kernel("traceQueries")
        .expect_err("wgpu offers no ray queries to slango");
    assert_eq!(error.kind(), slango::ErrorKind::Unsupported);
    Ok(())
}

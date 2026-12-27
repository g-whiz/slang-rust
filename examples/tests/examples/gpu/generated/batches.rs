//! The generated methods that record into a batch and that read the number of
//! thread groups from a buffer, on the backend `rhi`. The backend `wgpu`
//! offers no batch and has no indirect methods.

use slango::{
    Buffer, DispatchArguments, FilterMode, IndirectPromise, Sampler, SamplerOptions, Texture,
    TextureFormat, TextureOptions,
};

use crate::common::device;

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps a private field of zero size"
)]
mod buffer_batches {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/batches.slang"
    );
}

mod record_kernels {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/record-kernels.slang"
    );
}

mod texture_batches {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/texture-batches.slang"
    );
}

use buffer_batches::{AddAmountArgs, DoubleValuesArgs, GroupCounts, Shader, WriteGroupCountsArgs};

#[expect(
    unsafe_code,
    reason = "only an unsafe function creates the promise of an indirect command"
)]
fn promise() -> IndirectPromise {
    // SAFETY: each indirect command of these tests reads the counts [2, 1, 1]
    // or [1, 1, 1], which every device allows, from an element that
    // `writeGroupCounts` wrote in an earlier command or that the program wrote
    // when it created the buffer, and runs a kernel whose code does not use the
    // buffer of the counts.
    unsafe { IndirectPromise::new() }
}

#[test]
fn two_kernels_of_one_batch_run_in_order_once_it_is_submitted() -> slango::Result<()> {
    let device = device();
    let shader = Shader::load(&device)?;
    let initial = [1_u32, 2, 3, 4, 5, 6, 7, 8];
    let values = Buffer::from_slice(&device, &initial)?;
    let group_counts = Buffer::<GroupCounts>::zeroed(&device, 2)?;
    let add = AddAmountArgs {
        values: &values,
        group_counts: &group_counts,
        amount: 3,
    };
    let double = DoubleValuesArgs {
        values: &values,
        group_counts: &group_counts,
        amount: 0,
    };
    let mut batch = device.batch()?;
    shader.add_amount()?.record(&mut batch, &add, [8, 1, 1])?;
    shader
        .double_values()?
        .record_groups(&mut batch, &double, [1, 1, 1])?;
    assert_eq!(values.read()?, initial);
    batch.submit()?;
    assert_eq!(values.read()?, [8, 10, 12, 14, 8, 9, 10, 11]);
    Ok(())
}

#[test]
fn a_kernel_runs_on_the_thread_groups_that_another_kernel_wrote() -> slango::Result<()> {
    let device = device();
    let shader = Shader::load(&device)?;
    let values = Buffer::from_slice(&device, &[1_u32; 12])?;
    let group_counts = Buffer::<GroupCounts>::zeroed(&device, 2)?;
    let write = WriteGroupCountsArgs {
        values: &values,
        group_counts: &group_counts,
        amount: 2,
    };
    let double = DoubleValuesArgs {
        values: &values,
        group_counts: &group_counts,
        amount: 0,
    };
    let double_values = shader.double_values()?;
    let mut batch = device.batch()?;
    shader
        .write_group_counts()?
        .record(&mut batch, &write, [1, 1, 1])?;
    double_values.record_indirect(&mut batch, &double, &group_counts, 1, promise())?;
    batch.submit()?;
    assert_eq!(values.read()?, [2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1]);
    assert_eq!(
        group_counts.read()?,
        [GroupCounts::default(), GroupCounts::new(2, 1, 1)]
    );

    double_values.dispatch_indirect(&double, &group_counts, 1, promise())?;
    assert_eq!(values.read()?, [4, 4, 4, 4, 4, 4, 4, 4, 1, 1, 1, 1]);
    Ok(())
}

#[test]
fn a_kernel_samples_the_texture_that_the_kernel_before_it_in_the_batch_wrote() -> slango::Result<()>
{
    let device = device();
    let shader = texture_batches::Shader::load(&device)?;
    let options = TextureOptions::new_2d([2, 2], TextureFormat::Rgba16Float).with_storage();
    let image = Texture::from_data(&device, &options, &[[0_u16; 4]; 4])?;
    let linear = SamplerOptions::default().with_filter(FilterMode::Linear);
    let smooth = Sampler::new(&device, &linear)?;
    let samples = Buffer::<[f32; 4]>::zeroed(&device, 2)?;
    let paint = texture_batches::PaintArgs {
        written: &image,
        image: &image,
        smooth: &smooth,
        samples: &samples,
        scale: 4.0,
    };
    let sample = texture_batches::SampleImageArgs {
        written: &image,
        image: &image,
        smooth: &smooth,
        samples: &samples,
        scale: 0.0,
    };
    let mut batch = device.batch()?;
    shader.paint()?.record(&mut batch, &paint, [2, 2, 1])?;
    shader
        .sample_image()?
        .record_groups(&mut batch, &sample, [1, 1, 1])?;
    assert_eq!(image.read_level::<[u16; 4]>(0, 0)?, [[0; 4]; 4]);
    batch.submit()?;
    assert_eq!(
        samples.read()?,
        [[0.0, 0.0, 4.0, 1.0], [2.0, 2.0, 4.0, 1.0]]
    );
    Ok(())
}

#[test]
fn kernels_with_the_names_of_the_recording_methods_run_through_their_methods() -> slango::Result<()>
{
    use record_kernels::{
        DispatchIndirectArgs, RecordArgs, RecordGroupsArgs, RecordIndirectArgs, TArgs,
    };

    let device = device();
    let shader = record_kernels::Shader::load(&device)?;
    let values = &Buffer::from_slice(&device, &[1_u32; 4])?;
    let counts = [[2, 1, 1], [1, 1, 1]].map(|thread_groups| DispatchArguments { thread_groups });
    let counts = Buffer::from_slice(&device, &counts)?;
    let mut batch = device.batch()?;
    shader
        .record()?
        .record(&mut batch, &RecordArgs { values }, [4, 1, 1])?;
    shader
        .record_groups()?
        .record_groups(&mut batch, &RecordGroupsArgs { values }, [1, 1, 1])?;
    shader.record_indirect()?.record_indirect(
        &mut batch,
        &RecordIndirectArgs { values },
        &counts,
        0,
        promise(),
    )?;
    shader
        .t()?
        .record_indirect(&mut batch, &TArgs { values }, &counts, 1, promise())?;
    batch.submit()?;
    assert_eq!(values.read()?, [12, 12, 10, 10]);

    shader.dispatch_indirect()?.dispatch_indirect(
        &DispatchIndirectArgs { values },
        &counts,
        0,
        promise(),
    )?;
    assert_eq!(values.read()?, [120, 120, 10, 10]);
    Ok(())
}

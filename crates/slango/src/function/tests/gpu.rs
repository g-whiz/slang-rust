use crate::{Device, DeviceOptions, Tensor};

#[test]
fn calls_with_one_signature_share_a_kernel_through_every_handle_of_the_module() -> crate::Result<()>
{
    let device = Device::new(&DeviceOptions::default())?;
    let module = device
        .load_module_from_source("scale", "float scale(float x, float by) { return x * by; }")?;
    let x = Tensor::from_slice(&device, &[], &[3.0_f32])?;
    for (by, expected) in [(2.0_f32, 6.0_f32), (5.0, 15.0)] {
        let function = module.clone().function("scale")?;
        let product = function
            .call()
            .tensor("x", &x)
            .set("by", by)
            .evaluate::<f32>()?;
        assert_eq!(product.read()?, [expected]);
        assert_eq!(module.generated.len(), 1);
    }
    module
        .function("scale")?
        .call()
        .tensor("x", &x)
        .set("by", 2.0_f32)
        .run()?;
    assert_eq!(module.generated.len(), 2);
    Ok(())
}

#[test]
fn calls_of_other_sizes_share_a_kernel_and_a_call_of_another_rank_gets_its_own() -> crate::Result<()>
{
    let device = Device::new(&DeviceOptions::default())?;
    let module =
        device.load_module_from_source("negate", "float negate(float x) { return -x; }")?;
    let negate = module.function("negate")?;
    let data = [1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0];
    let numbers = Tensor::from_slice(&device, &[6], &data)?;
    for (x, kernels) in [
        (numbers.clone(), 1),
        (numbers.slice(0, 2..5)?, 1),
        (numbers.slice(0, 5..6)?, 1),
        (numbers.reshape(&[2, 3])?, 2),
        (numbers.reshape(&[3, 2])?.permute(&[1, 0])?, 2),
    ] {
        let negated = negate.call().tensor("x", &x).evaluate::<f32>()?;
        assert_eq!(negated.shape(), x.shape());
        let expected: Vec<f32> = x.read()?.into_iter().map(|x| -x).collect();
        assert_eq!(negated.read()?, expected);
        assert_eq!(module.generated.len(), kernels);
    }
    let x = numbers.slice(0, 0..1)?;
    let short = Tensor::<f32>::zeroed(&device, &[])?;
    let long = Tensor::<f32>::zeroed(&device, &[1])?;
    for result in [&short, &long] {
        negate.call().tensor("x", &x).result(result).run()?;
        assert_eq!(result.read()?, [-1.0]);
        assert_eq!(module.generated.len(), 2);
    }
    Ok(())
}

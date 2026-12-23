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

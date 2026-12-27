//! The tests of textures with several mip levels and of textures of integers,
//! which kernels read on a device of the type `DeviceType::Cuda`.

use slango::{
    Buffer, Device, Element, ErrorKind, FilterMode, Kernel, Texture, TextureElement, TextureFormat,
    TextureOptions,
};

use crate::common::{cuda_device, kernel, sampler};

/// Copies the texels of the mip level `level` of `image` to `output`.
const READ_LEVEL: &str = r#"
Texture2D<float4> image;
RWStructuredBuffer<float4> output;
uniform uint level;
uniform uint width;

[shader("compute")]
[numthreads(1, 1, 1)]
void readLevel(uint3 id : SV_DispatchThreadID)
{
    output[id.y * width + id.x] = image.Load(int3(int2(id.xy), int(level)));
}
"#;

/// Returns the texels of the mip level `level` of a texture of 4 by 4 texels.
fn texels(level: u16) -> Vec<[f32; 4]> {
    (0..16_u16 >> (2 * level))
        .map(|index| {
            let value = f32::from(100 * level + index);
            [value, -value, 0.25, 1.0]
        })
        .collect()
}

/// Returns a texture of 4 by 4 texels whose three mip levels hold [`texels`].
fn levelled(device: &Device) -> slango::Result<Texture> {
    let options = TextureOptions::new_2d([4, 4], TextureFormat::Rgba32Float).with_all_mip_levels();
    let image = Texture::from_data(device, &options, &texels(0))?;
    assert_eq!(image.mip_levels(), 3);
    assert_eq!(image.read_level::<[f32; 4]>(1, 0)?, [[0.0; 4]; 4]);
    for level in 1..3 {
        image.write_level(level.into(), 0, &texels(level))?;
    }
    Ok(image)
}

/// Asserts that the kernel of [`READ_LEVEL`] reads each level of `image`, a
/// texture of [`levelled`].
fn assert_reads_every_level(read: &Kernel, image: &Texture) -> slango::Result<()> {
    for level in 0..3 {
        let expected = texels(level);
        let output = Buffer::<[f32; 4]>::zeroed(image.device(), expected.len())?;
        read.call()
            .texture("image", image)
            .bind("output", &output)
            .set("level", u32::from(level))
            .set("width", 4_u32 >> level)
            .dispatch([4 >> level, 4 >> level, 1])?;
        assert_eq!(output.read()?, expected, "the level {level}");
    }
    Ok(())
}

#[test]
fn a_kernel_reads_every_mip_level_of_a_texture_on_cuda() -> slango::Result<()> {
    let Some(device) =
        cuda_device("gpu::cuda::textures::a_kernel_reads_every_mip_level_of_a_texture_on_cuda")
    else {
        return Ok(());
    };
    let image = levelled(&device)?;
    for level in 0..3 {
        assert_eq!(
            image.read_level::<[f32; 4]>(level.into(), 0)?,
            texels(level)
        );
    }
    assert_reads_every_level(&kernel(&device, READ_LEVEL, "readLevel"), &image)
}

#[test]
fn a_kernel_reads_through_the_handles_of_the_mip_levels_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device(
        "gpu::cuda::textures::a_kernel_reads_through_the_handles_of_the_mip_levels_on_cuda",
    ) else {
        return Ok(());
    };
    let image = levelled(&device)?;
    let read = kernel(&device, READ_LEVEL, "readLevel");
    let mut batch = device.batch()?;
    let mut read_back = Vec::new();
    for level in 0..3 {
        let handle = image.level(level.into())?;
        let extent = handle.extent();
        assert_eq!(
            (extent, handle.mip_levels()),
            ([4 >> level, 4 >> level, 1], 1)
        );
        assert_eq!(handle.read_level::<[f32; 4]>(0, 0)?, texels(level));
        let outputs = [
            Buffer::<[f32; 4]>::zeroed(&device, texels(level).len())?,
            Buffer::<[f32; 4]>::zeroed(&device, texels(level).len())?,
        ];
        let mut call = read.call();
        call.texture("image", &handle)
            .set("level", 0_u32)
            .set("width", extent[0]);
        call.bind("output", &outputs[0]).dispatch(extent)?;
        call.bind("output", &outputs[1])
            .record(&mut batch, extent)?;
        read_back.push((level, outputs));
    }
    batch.submit()?;
    for (level, [dispatched, recorded]) in read_back {
        assert_eq!(dispatched.read()?, texels(level), "the level {level}");
        assert_eq!(recorded.read()?, texels(level), "the level {level}");
    }
    let changed = [[7.0_f32, 8.0, 9.0, 1.0]; 4];
    image.level(1)?.write_level(0, 0, &changed)?;
    assert_eq!(image.read_level::<[f32; 4]>(0, 0)?, texels(0));
    assert_eq!(image.read_level::<[f32; 4]>(1, 0)?, changed);
    assert_eq!(image.read_level::<[f32; 4]>(2, 0)?, texels(2));
    Ok(())
}

#[test]
fn a_mip_level_of_a_cube_is_refused_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::textures::a_mip_level_of_a_cube_is_refused_on_cuda")
    else {
        return Ok(());
    };
    let options = TextureOptions::new_cube(4, TextureFormat::R32Float);
    assert_eq!(Texture::new(&device, &options)?.level(0)?.mip_levels(), 1);
    let cube = Texture::new(&device, &options.with_mip_levels(2))?;
    for level in 0..2 {
        let error = cube.level(level).expect_err("CUDA has no such view");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    }
    let error = cube.level(2).expect_err("the cube has two levels");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    let written = [1.0_f32, 2.0, 3.0, 4.0];
    cube.write_level(1, 5, &written)?;
    assert_eq!(cube.read_level::<f32>(1, 5)?, written);
    assert_eq!(cube.read_level::<f32>(1, 4)?, [0.0; 4]);
    Ok(())
}

#[test]
fn a_kernel_reads_through_the_handles_of_the_mip_levels_of_an_array_of_cubes_on_cuda()
-> slango::Result<()> {
    const READ_CUBES: &str = r#"
TextureCubeArray<float4> image;
SamplerState pick;
RWStructuredBuffer<float4> output;
uniform uint width;

[shader("compute")]
[numthreads(1, 1, 1)]
void readCubes(uint3 id : SV_DispatchThreadID)
{
    float2 place = 2.0 * (float2(id.xy) + 0.5) / float(width) - 1.0;
    float u = place.x;
    float v = place.y;
    float3 directions[6] = {
        float3(1.0, -v, -u), float3(-1.0, -v, u),
        float3(u, 1.0, v), float3(u, -1.0, -v),
        float3(u, -v, 1.0), float3(-u, -v, -1.0),
    };
    float4 direction = float4(directions[id.z % 6], id.z / 6);
    output[(id.z * width + id.y) * width + id.x] = image.SampleLevel(pick, direction, 0.0);
}
"#;
    let Some(device) = cuda_device(
        "gpu::cuda::textures::a_kernel_reads_through_the_handles_of_the_mip_levels_of_an_array_of_cubes_on_cuda",
    ) else {
        return Ok(());
    };
    let read = kernel(&device, READ_CUBES, "readCubes");
    let pick = sampler(&device, FilterMode::Nearest);
    let face = |level: u16, layer: u16| -> Vec<[f32; 4]> {
        (0..16_u16 >> (2 * level))
            .map(|index| {
                let value = f32::from(1000 * level + 16 * layer + index);
                [value, -value, 0.25, 1.0]
            })
            .collect()
    };
    for cubes in [1_u16, 2] {
        let options = TextureOptions::new_cube_array(4, cubes.into(), TextureFormat::Rgba32Float)
            .with_all_mip_levels();
        let image = Texture::new(&device, &options)?;
        assert_eq!(image.mip_levels(), 3);
        for level in 0..3 {
            for layer in 0..6 * cubes {
                image.write_level(level.into(), layer.into(), &face(level, layer))?;
            }
        }
        for level in 0..3 {
            let handle = image.level(level.into())?;
            let width = 4_u32 >> level;
            assert_eq!(
                (handle.extent(), handle.layers(), handle.mip_levels()),
                ([width, width, 1], 6 * u32::from(cubes), 1)
            );
            let faces: Vec<Vec<[f32; 4]>> =
                (0..6 * cubes).map(|layer| face(level, layer)).collect();
            for (layer, expected) in (0..).zip(&faces) {
                assert_eq!(&handle.read_level::<[f32; 4]>(0, layer)?, expected);
            }
            let expected = faces.concat();
            let output = Buffer::<[f32; 4]>::zeroed(&device, expected.len())?;
            read.call()
                .texture("image", &handle)
                .sampler("pick", &pick)
                .bind("output", &output)
                .set("width", width)
                .dispatch([width, width, handle.layers()])?;
            assert_eq!(output.read()?, expected, "{cubes} cubes, the level {level}");
        }
    }
    Ok(())
}

#[test]
fn no_mip_level_is_generated_on_cuda_and_the_texture_stays_usable() -> slango::Result<()> {
    let Some(device) = cuda_device(
        "gpu::cuda::textures::no_mip_level_is_generated_on_cuda_and_the_texture_stays_usable",
    ) else {
        return Ok(());
    };
    let assert_refused = |image: &Texture| {
        let error = image
            .generate_mip_levels()
            .expect_err("CUDA draws into no texture and writes none");
        assert_eq!(
            (error.kind(), error.to_string().as_str()),
            (
                ErrorKind::Unsupported,
                "cannot generate the mip levels of a texture: a device of the type CUDA offers no render pipelines and no textures that a kernel writes"
            ),
            "{image:?}"
        );
    };
    for options in [
        TextureOptions::new_2d([4, 4], TextureFormat::Rgba8Unorm),
        TextureOptions::new_2d([4, 4], TextureFormat::R32Uint),
        TextureOptions::new_2d_array([4, 4], 2, TextureFormat::Rgba8UnormSrgb),
        TextureOptions::new_3d([4, 4, 4], TextureFormat::Rgba16Float),
        TextureOptions::new_cube(4, TextureFormat::Rgba16Float),
        TextureOptions::new_cube_array(4, 2, TextureFormat::Rgba16Float),
    ] {
        Texture::new(&device, &options)?.generate_mip_levels()?;
        assert_refused(&Texture::new(&device, &options.with_mip_levels(2))?);
    }
    let image = levelled(&device)?;
    assert_refused(&image);
    assert_reads_every_level(&kernel(&device, READ_LEVEL, "readLevel"), &image)
}

/// Asserts that a kernel reads the exact values `levels` of a texture of 2 by 1
/// texels of integers, whose parameter has the elements `element` and the
/// attribute `[format(...)]` of `name`.
fn assert_reads_integers<T>(
    device: &Device,
    (format, name, element): (TextureFormat, &str, &str),
    levels: ([T; 2], T),
) -> slango::Result<()>
where
    T: TextureElement + Element + PartialEq + std::fmt::Debug,
{
    let source = format!(
        r#"
[format("{name}")] Texture2D<{element}> image;
RWStructuredBuffer<{element}> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void readIntegers()
{{
    output[0] = image.Load(int3(0, 0, 0));
    output[1] = image.Load(int3(1, 0, 0));
    output[2] = image.Load(int3(0, 0, 1));
}}
"#
    );
    let options = TextureOptions::new_2d([2, 1], format).with_all_mip_levels();
    let image = Texture::from_data(device, &options, &levels.0)?;
    image.write_level(1, 0, &[levels.1])?;
    let output = Buffer::<T>::zeroed(device, 3)?;
    kernel(device, &source, "readIntegers")
        .call()
        .texture("image", &image)
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    let [first, second] = levels.0;
    assert_eq!(output.read()?, [first, second, levels.1], "{format:?}");
    Ok(())
}

#[test]
fn a_kernel_reads_textures_of_integers_on_cuda() -> slango::Result<()> {
    let Some(device) =
        cuda_device("gpu::cuda::textures::a_kernel_reads_textures_of_integers_on_cuda")
    else {
        return Ok(());
    };
    assert_reads_integers(
        &device,
        (TextureFormat::R32Uint, "r32ui", "uint"),
        ([u32::MAX, 16_777_217], 3),
    )?;
    assert_reads_integers(
        &device,
        (TextureFormat::R32Sint, "r32i", "int"),
        ([i32::MIN, -16_777_217], -3),
    )?;
    assert_reads_integers(
        &device,
        (TextureFormat::Rgba32Uint, "rgba32ui", "uint4"),
        ([[u32::MAX, 0, 1, 2], [3, 4, 5, 16_777_217]], [6, 7, 8, 9]),
    )
}

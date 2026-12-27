use std::collections::HashSet;

use super::{
    BindlessLimits, BufferHandle, ResourceHandle, RwBufferHandle, SamplerHandle, TextureHandle,
    TlasHandle,
};
use crate::__private::HandleElement;
use crate::marshal::{Element, bytes_of, handles_of, rust_type_name};

const BYTES: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

fn assert_plain_data<T: Copy + Send + Sync + std::hash::Hash + Eq + std::fmt::Debug>() {}

#[test]
fn a_handle_is_plain_data_whatever_its_elements_are() {
    assert_plain_data::<BufferHandle<f32>>();
    assert_plain_data::<RwBufferHandle<[f32; 4]>>();
    assert_plain_data::<TextureHandle>();
    assert_plain_data::<SamplerHandle>();
    assert_plain_data::<TlasHandle>();
    assert_plain_data::<ResourceHandle>();
}

fn assert_round_trip<H: HandleElement + Element + PartialEq + std::fmt::Debug>(name: &str) {
    let handle = H::from_bytes(BYTES);
    assert_eq!(H::STRIDE, 8);
    assert_eq!(handle.to_bytes(), BYTES);
    assert_eq!(bytes_of(&[handle, handle]), [BYTES, BYTES].concat());
    assert_eq!(H::read_bytes(&BYTES), Some(handle));
    assert_eq!(H::read_bytes(&BYTES[1..]), None);
    let erased: ResourceHandle = handle.into();
    assert_eq!(rust_type_name(&erased.element_type()), name);
    assert_eq!(erased.table(), None);
    assert!(erased.backend().is_none());
    assert_eq!(handles_of(&[handle, handle]), [(0, erased), (8, erased)]);
}

#[test]
fn each_handle_takes_8_bytes_and_keeps_them() {
    assert_round_trip::<BufferHandle<f32>>("BufferHandle<f32>");
    assert_round_trip::<RwBufferHandle<[u32; 4]>>("RwBufferHandle<[u32; 4]>");
    assert_round_trip::<BufferHandle<TextureHandle>>("BufferHandle<TextureHandle>");
    assert_round_trip::<TextureHandle>("TextureHandle");
    assert_round_trip::<SamplerHandle>("SamplerHandle");
    assert_round_trip::<TlasHandle>("TlasHandle");
}

#[test]
fn erased_handles_of_different_types_differ() {
    let erased: HashSet<ResourceHandle> = [
        TextureHandle::from_bytes(BYTES).into(),
        SamplerHandle::from_bytes(BYTES).into(),
        BufferHandle::<f32>::from_bytes(BYTES).into(),
        BufferHandle::<u32>::from_bytes(BYTES).into(),
        RwBufferHandle::<f32>::from_bytes(BYTES).into(),
        TextureHandle::from_bytes(BYTES).into(),
    ]
    .into();
    assert_eq!(erased.len(), 5);
}

#[test]
fn plain_elements_hold_no_handle() {
    assert_eq!(handles_of(&[1.0_f32, 2.0]), []);
}

#[test]
fn each_setter_of_the_limits_changes_its_own_count() {
    let limits = BindlessLimits::default()
        .with_buffers(1)
        .with_textures(2)
        .with_samplers(3)
        .with_combined_texture_samplers(4)
        .with_acceleration_structures(5);
    assert_eq!(
        [
            limits.buffers,
            limits.textures,
            limits.samplers,
            limits.combined_texture_samplers,
            limits.acceleration_structures
        ],
        [1, 2, 3, 4, 5]
    );
}

#[cfg(feature = "rhi")]
#[test]
fn the_default_limits_are_those_of_slang_rhi() {
    let BindlessLimits {
        buffers,
        textures,
        samplers,
        combined_texture_samplers,
        acceleration_structures,
    } = BindlessLimits::new();
    assert_eq!(
        slang_rhi::BindlessLimits::new()
            .with_buffers(buffers)
            .with_textures(textures)
            .with_samplers(samplers)
            .with_combined_texture_samplers(combined_texture_samplers)
            .with_acceleration_structures(acceleration_structures),
        slang_rhi::BindlessLimits::new()
    );
}

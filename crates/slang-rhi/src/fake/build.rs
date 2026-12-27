use std::slice;

use slang_rhi_sys::{
    AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInput, AccelerationStructureBuildInputType,
    AccelerationStructureBuildMode, AccelerationStructureGeometryFlags,
    AccelerationStructureQueryDesc, BufferOffsetPair, IAccelerationStructure, ICommandEncoder,
    IMicromap, MicromapBuildDesc, MicromapBuildFlags,
};

use super::{Event, header, unexpected};

/// The name of a fake buffer and an offset in it.
type Place = (&'static str, usize);

/// The fields of the native description of a build of an acceleration
/// structure of triangles, which a test compares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeStructureBuild {
    pub(crate) geometries: Vec<NativeTriangles>,
    pub(crate) mode: AccelerationStructureBuildMode,
    pub(crate) flags: AccelerationStructureBuildFlags,
    pub(crate) source: Option<&'static str>,
    pub(crate) query_count: u32,
}

/// The fields of one geometry of a [`NativeStructureBuild`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeTriangles {
    pub(crate) vertices: Place,
    pub(crate) vertex_count: u32,
    pub(crate) vertex_stride: u32,
    pub(crate) flags: AccelerationStructureGeometryFlags,
}

/// The fields of the native description of a build of a micromap, which a test
/// compares. The histogram holds the count, the subdivision level, and the
/// format of each of its elements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeMicromapBuild {
    pub(crate) data: Place,
    pub(crate) records: Place,
    pub(crate) record_stride: u32,
    pub(crate) histogram: Vec<[u32; 3]>,
    pub(crate) flags: MicromapBuildFlags,
}

/// Returns the place that `pair` names.
///
/// # Safety
///
/// The buffer of `pair` is a live fake buffer. Breaking this is undefined
/// behaviour.
unsafe fn place(pair: &BufferOffsetPair) -> Place {
    // SAFETY: the caller guarantees the condition of `header`.
    (unsafe { header(pair.buffer) }.name, pair.offset)
}

/// Copies the geometry `input`, which is one of triangles.
///
/// # Safety
///
/// The type of `input` names its live field, and its vertex buffer is a live
/// fake buffer. Breaking either is undefined behaviour.
unsafe fn triangles(input: &AccelerationStructureBuildInput) -> NativeTriangles {
    if input.r#type != AccelerationStructureBuildInputType::Triangles {
        unexpected();
    }
    // SAFETY: the caller guarantees that the type names the live field.
    let raw = unsafe { &input.anon0.triangles };
    NativeTriangles {
        // SAFETY: the caller guarantees the condition of `place`.
        vertices: unsafe { place(&raw.vertexBuffers[0]) },
        vertex_count: raw.vertexCount,
        vertex_stride: raw.vertexStride,
        flags: raw.flags,
    }
}

pub(super) unsafe extern "system" fn encoder_build_acceleration_structure(
    this: *mut ICommandEncoder,
    desc: *const AccelerationStructureBuildDesc,
    destination: *mut IAccelerationStructure,
    source: *mut IAccelerationStructure,
    scratch: BufferOffsetPair,
    query_count: u32,
    _: *const AccelerationStructureQueryDesc,
) {
    // SAFETY: the vtable that names this function belongs to a live fake
    // encoder only.
    let encoder = unsafe { header(this) };
    // SAFETY: the crate passes a live descriptor.
    let desc = unsafe { &*desc };
    let count = usize::try_from(desc.inputCount).expect("the count fits");
    // SAFETY: the crate passes `count` readable inputs.
    let inputs = unsafe { slice::from_raw_parts(desc.inputs, count) };
    encoder.log.push(Event::BuildAccelerationStructure {
        object: encoder.name,
        build: NativeStructureBuild {
            geometries: inputs
                .iter()
                // SAFETY: the crate passes checked inputs, and the test gives
                // them fake buffers.
                .map(|input| unsafe { triangles(input) })
                .collect(),
            mode: desc.mode,
            flags: desc.flags,
            // SAFETY: a source that is not null is a live fake structure.
            source: (!source.is_null()).then(|| unsafe { header(source) }.name),
            query_count,
        },
        // SAFETY: the crate passes a live fake structure.
        destination: unsafe { header(destination) }.name,
        // SAFETY: the crate passes a live fake buffer.
        scratch: unsafe { place(&scratch) },
    });
}

pub(super) unsafe extern "system" fn encoder_build_micromap(
    this: *mut ICommandEncoder,
    desc: *const MicromapBuildDesc,
    destination: *mut IMicromap,
    scratch: BufferOffsetPair,
) {
    // SAFETY: the vtable that names this function belongs to a live fake
    // encoder only.
    let encoder = unsafe { header(this) };
    // SAFETY: the crate passes a live descriptor.
    let desc = unsafe { &*desc };
    let count = usize::try_from(desc.histogramCount).expect("the count fits");
    // SAFETY: the crate passes `count` readable elements.
    let histogram = unsafe { slice::from_raw_parts(desc.histogram, count) };
    encoder.log.push(Event::BuildMicromap {
        object: encoder.name,
        build: NativeMicromapBuild {
            // SAFETY: the crate passes a live fake buffer.
            data: unsafe { place(&desc.dataBuffer) },
            // SAFETY: the crate passes a live fake buffer.
            records: unsafe { place(&desc.descriptorBuffer) },
            record_stride: desc.descriptorStride,
            histogram: histogram
                .iter()
                .map(|usage| [usage.count, usage.subdivisionLevel, usage.format])
                .collect(),
            flags: desc.flags,
        },
        // SAFETY: the crate passes a live fake micromap.
        destination: unsafe { header(destination) }.name,
        // SAFETY: the crate passes a live fake buffer.
        scratch: unsafe { place(&scratch) },
    });
}

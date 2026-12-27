use std::rc::Rc;

use super::LinearSweptSpheresIndexingMode;
use super::upload::{index_buffer, input_buffer};
use crate::buffer::Buffer;
use crate::device::Device;
use crate::error::{Error, Operation, Result};
use crate::geometry_feature::GeometryFeature;

/// The centres and the radii of spheres in device memory, which the crate
/// checked and copied from host data.
///
/// [`AccelerationStructureBuildInputSpheres::from_data`](crate::AccelerationStructureBuildInputSpheres::from_data)
/// describes a geometry of the spheres. Nothing else can write the buffers, so
/// the values stay valid. Keep the value until the recording of the build of
/// the geometry, because the command buffer keeps the memory after that.
///
/// # Examples
///
/// See the example of
/// [`AccelerationStructureBuildInputSpheres`](crate::AccelerationStructureBuildInputSpheres).
#[derive(Debug)]
pub struct SphereData {
    positions: Buffer,
    radii: Buffer,
    count: u32,
}

impl SphereData {
    /// Copies the spheres with the centres `positions` and the radii `radii`
    /// to `device`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`AccelerationStructureBuildInputSpheres`](crate::AccelerationStructureBuildInputSpheres).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no spheres. Returns an error
    /// of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `positions` is empty, when `radii`
    /// has another length, or when a coordinate is not finite or a radius is
    /// not finite or is negative, and names the sphere. Returns the error of
    /// [`Device::create_buffer`] when a buffer cannot be created.
    pub fn new(device: &Device, positions: &[[f32; 3]], radii: &[f32]) -> Result<Self> {
        let operation = Operation::CreateSphereData;
        GeometryFeature::SPHERES.check(device.info(), operation)?;
        let count = check_sphere_values(positions, radii, operation)?;
        Self::upload(device, positions, radii, count)
    }

    /// Copies the `count` checked spheres, which are the vertices of a geometry
    /// of either kind.
    fn upload(device: &Device, positions: &[[f32; 3]], radii: &[f32], count: u32) -> Result<Self> {
        Ok(Self {
            positions: input_buffer(device, &bytes_of(positions.iter().flatten()))?,
            radii: input_buffer(device, &bytes_of(radii))?,
            count,
        })
    }

    /// Returns the buffers of the centres and the radii, and their count.
    pub(super) fn vertices(&self) -> (&Buffer, &Buffer, u32) {
        (&self.positions, &self.radii, self.count)
    }
}

/// The vertices and the indices of linear swept spheres in device memory,
/// which the crate checked and copied from host data.
///
/// [`AccelerationStructureBuildInputLinearSweptSpheres::from_data`](crate::AccelerationStructureBuildInputLinearSweptSpheres::from_data)
/// describes a geometry of the segments. Nothing else can write the buffers,
/// so the values stay valid. Keep the value until the recording of the build
/// of the geometry, because the command buffer keeps the memory after that.
///
/// # Examples
///
/// See the example of
/// [`AccelerationStructureBuildInputLinearSweptSpheres`](crate::AccelerationStructureBuildInputLinearSweptSpheres).
#[derive(Debug)]
pub struct LinearSweptSpheresData {
    spheres: SphereData,
    indices: Buffer,
    values: Rc<[u32]>,
    index_count: u32,
    mode: LinearSweptSpheresIndexingMode,
}

impl LinearSweptSpheresData {
    /// Copies the vertices with the centres `positions` and the radii `radii`,
    /// and the indices `indices`, which name segments in the mode `mode`, to
    /// `device`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`AccelerationStructureBuildInputLinearSweptSpheres`](crate::AccelerationStructureBuildInputLinearSweptSpheres).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no linear swept spheres.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when one of these does not hold, and
    /// names the vertex or the index that breaks it:
    ///
    /// - The vertices meet the conditions of [`SphereData::new`].
    /// - There is at least one index, and in the mode
    ///   [`LinearSweptSpheresIndexingMode::List`] the count is even.
    /// - Each index names a vertex, and in the mode
    ///   [`LinearSweptSpheresIndexingMode::Successive`] a vertex follows it.
    ///
    /// Returns the error of [`Device::create_buffer`] when a buffer cannot be
    /// created.
    pub fn new(
        device: &Device,
        positions: &[[f32; 3]],
        radii: &[f32],
        indices: &[u32],
        mode: LinearSweptSpheresIndexingMode,
    ) -> Result<Self> {
        let operation = Operation::CreateLinearSweptSpheresData;
        GeometryFeature::LINEAR_SWEPT_SPHERES.check(device.info(), operation)?;
        let vertex_count = check_sphere_values(positions, radii, operation)?;
        let index_count = check_segment_indices(indices, vertex_count, mode, operation)?;
        Ok(Self {
            spheres: SphereData::upload(device, positions, radii, vertex_count)?,
            indices: index_buffer(device, indices)?,
            values: indices.into(),
            index_count,
            mode,
        })
    }

    /// Returns the vertices of the segments.
    pub(super) fn spheres(&self) -> &SphereData {
        &self.spheres
    }

    /// Returns the index buffer, the count of the indices, and their mode.
    pub(super) fn indices(&self) -> (&Buffer, u32, LinearSweptSpheresIndexingMode) {
        (&self.indices, self.index_count, self.mode)
    }

    /// Returns the values that the index buffer holds.
    pub(super) fn index_values(&self) -> &Rc<[u32]> {
        &self.values
    }
}

/// Returns the bytes of `values` as the device reads them.
fn bytes_of<'v>(values: impl IntoIterator<Item = &'v f32>) -> Vec<u8> {
    values
        .into_iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// Checks the centres and the radii of spheres and returns their count.
fn check_sphere_values(positions: &[[f32; 3]], radii: &[f32], operation: Operation) -> Result<u32> {
    if positions.len() != radii.len() {
        return Err(Error::invalid(
            operation,
            format!(
                "{} positions come with {} radii",
                positions.len(),
                radii.len()
            ),
        ));
    }
    if positions.is_empty() {
        return Err(Error::invalid(operation, "there are no spheres"));
    }
    let count = u32::try_from(positions.len()).map_err(|_overflow| {
        Error::invalid(operation, "there are more spheres than a u32 counts")
    })?;
    for (index, (position, radius)) in positions.iter().zip(radii).enumerate() {
        if !position.iter().all(|value| value.is_finite()) {
            return Err(Error::invalid(
                operation,
                format!("the position {index}, {position:?}, is not finite"),
            ));
        }
        if !radius.is_finite() || *radius < 0.0 {
            return Err(Error::invalid(
                operation,
                format!("the radius {index}, {radius}, is not a finite value of at least 0"),
            ));
        }
    }
    Ok(count)
}

/// Checks that `indices` name segments among `vertex_count` vertices in the
/// mode `mode`, and returns the count of the indices.
fn check_segment_indices(
    indices: &[u32],
    vertex_count: u32,
    mode: LinearSweptSpheresIndexingMode,
    operation: Operation,
) -> Result<u32> {
    if indices.is_empty() {
        return Err(Error::invalid(operation, "there are no indices"));
    }
    let count = u32::try_from(indices.len()).map_err(|_overflow| {
        Error::invalid(operation, "there are more indices than a u32 counts")
    })?;
    let end = match mode {
        LinearSweptSpheresIndexingMode::List => {
            if !count.is_multiple_of(2) {
                return Err(Error::invalid(
                    operation,
                    format!("the index count {count} of a list is not a multiple of 2"),
                ));
            }
            vertex_count
        }
        LinearSweptSpheresIndexingMode::Successive => vertex_count.saturating_sub(1),
    };
    if let Some((position, index)) = indices.iter().enumerate().find(|(_, index)| **index >= end) {
        return Err(Error::invalid(
            operation,
            format!(
                "the index {position}, {index}, names a vertex past the {vertex_count} vertices in the mode {mode:?}"
            ),
        ));
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    const OPERATION: Operation = Operation::CreateSphereData;

    fn assert_invalid(result: Result<u32>, fragment: &str) {
        let error = result.expect_err(fragment);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), OPERATION);
        assert!(error.to_string().contains(fragment), "{error}");
    }

    #[test]
    fn check_sphere_values_takes_only_finite_centres_and_radii_from_zero() {
        let check = |positions: &[[f32; 3]], radii: &[f32]| {
            check_sphere_values(positions, radii, OPERATION)
        };
        let far = [f32::MAX, f32::MIN, 0.0];
        assert_eq!(check(&[far, [0.0; 3]], &[0.0, f32::MAX]).expect("valid"), 2);
        assert_invalid(check(&[], &[]), "no spheres");
        assert_invalid(check(&[[0.0; 3]], &[]), "1 positions come with 0 radii");
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for axis in 0..3 {
                let mut position = [0.0; 3];
                position[axis] = value;
                assert_invalid(check(&[[0.0; 3], position], &[1.0, 1.0]), "the position 1");
            }
            assert_invalid(check(&[[0.0; 3]; 3], &[1.0, 1.0, value]), "the radius 2");
        }
        assert_invalid(check(&[[0.0; 3]], &[-f32::MIN_POSITIVE]), "the radius 0");
    }

    #[test]
    fn check_segment_indices_keeps_both_ends_of_a_segment_among_the_vertices() {
        let check = |indices: &[u32], vertices, mode| {
            check_segment_indices(indices, vertices, mode, OPERATION)
        };
        let (list, successive) = (
            LinearSweptSpheresIndexingMode::List,
            LinearSweptSpheresIndexingMode::Successive,
        );
        assert_eq!(check(&[0, 2, 2, 1], 3, list).expect("valid"), 4);
        assert_eq!(check(&[1, 0, 1], 3, successive).expect("valid"), 3);
        for mode in [list, successive] {
            assert_invalid(check(&[], 3, mode), "no indices");
            assert_invalid(check(&[0, u32::MAX], 3, mode), "the index 1, 4294967295");
        }
        assert_invalid(check(&[0, 1, 1], 3, list), "the index count 3 of a list");
        assert_invalid(check(&[0, 3], 3, list), "the index 1, 3");
        assert_invalid(check(&[0, 1, 2], 3, successive), "the index 2, 2");
        assert_invalid(check(&[0], 1, successive), "the index 0, 0");
    }

    #[test]
    fn the_bytes_of_values_are_little_endian() {
        assert_eq!(bytes_of(&[1.0, -2.0]), [0, 0, 0x80, 0x3F, 0, 0, 0, 0xC0]);
    }

    #[cfg(feature = "cpu")]
    mod ffi {
        use std::ptr::NonNull;

        use slang_rhi_sys::{
            AccelerationStructureBuildInputType, AccelerationStructureGeometryFlags as RawFlags,
            LinearSweptSpheresEndCapsMode, LinearSweptSpheresIndexingMode as RawMode,
        };

        use super::super::super::{
            AccelerationStructureBuildInputLinearSweptSpheres,
            AccelerationStructureBuildInputSpheres, AccelerationStructureBuildInputs,
            AccelerationStructureGeometryFlags, LinearSweptSpheresEndCaps, RawInputs,
            SphereVertices,
        };
        use super::super::{LinearSweptSpheresData, SphereData};
        use crate::LinearSweptSpheresIndexingMode;
        use crate::buffer::Buffer;
        use crate::error::{ErrorKind, Operation};
        use crate::fake::{cpu_buffer, cpu_device};

        const OPERATION: Operation = Operation::BuildAccelerationStructure;

        #[test]
        fn the_raw_inputs_of_spheres_name_the_buffers_of_the_data() {
            let device = cpu_device();
            let spheres = |count| SphereData {
                positions: cpu_buffer(&device, 64),
                radii: cpu_buffer(&device, 64),
                count,
            };
            let (first, second) = (spheres(2), spheres(5));
            let geometries = [
                AccelerationStructureBuildInputSpheres::from_data(&first)
                    .with_flags(AccelerationStructureGeometryFlags::OPAQUE),
                AccelerationStructureBuildInputSpheres::from_data(&second),
            ];
            let inputs = AccelerationStructureBuildInputs::Spheres(&geometries);
            let raw = RawInputs::new(&inputs, OPERATION).expect("fits");
            assert_eq!(raw.inputs.len(), 2);
            for ((input, data), flags) in raw
                .inputs
                .iter()
                .zip([&first, &second])
                .zip([RawFlags::Opaque, RawFlags::None])
            {
                assert_eq!(input.r#type, AccelerationStructureBuildInputType::Spheres);
                // SAFETY: the type of the input says that it holds spheres.
                let raw = unsafe { input.anon0.spheres };
                assert_eq!((raw.vertexBufferCount, raw.vertexCount), (1, data.count));
                let (positions, radii) = (raw.vertexPositionBuffers[0], raw.vertexRadiusBuffers[0]);
                assert_eq!(positions.buffer, data.positions.as_non_null().as_ptr());
                assert_eq!(radii.buffer, data.radii.as_non_null().as_ptr());
                assert_eq!((positions.offset, radii.offset), (0, 0));
                assert_eq!((raw.vertexPositionStride, raw.vertexRadiusStride), (12, 4));
                assert!(raw.indexBuffer.buffer.is_null());
                assert_eq!(raw.flags, flags);
            }
            assert_eq!(
                inputs.buffers(),
                [
                    &first.positions,
                    &first.radii,
                    &second.positions,
                    &second.radii
                ]
                .map(Buffer::as_non_null)
            );
        }

        #[test]
        fn the_raw_input_of_a_strand_names_the_buffers_of_the_data() {
            let device = cpu_device();
            for (mode, raw_mode, primitives) in [
                (LinearSweptSpheresIndexingMode::List, RawMode::List, 2),
                (
                    LinearSweptSpheresIndexingMode::Successive,
                    RawMode::Successive,
                    4,
                ),
            ] {
                let data = LinearSweptSpheresData {
                    spheres: SphereData {
                        positions: cpu_buffer(&device, 64),
                        radii: cpu_buffer(&device, 64),
                        count: 5,
                    },
                    indices: cpu_buffer(&device, 64),
                    values: [0, 1, 2, 3].into(),
                    index_count: 4,
                    mode,
                };
                let geometry = [
                    AccelerationStructureBuildInputLinearSweptSpheres::from_data(&data)
                        .with_end_caps(LinearSweptSpheresEndCaps::None),
                ];
                let inputs = AccelerationStructureBuildInputs::LinearSweptSpheres(&geometry);
                let raw = RawInputs::new(&inputs, OPERATION).expect("fits");
                let [input] = &raw.inputs[..] else {
                    panic!("{} inputs", raw.inputs.len());
                };
                assert_eq!(
                    input.r#type,
                    AccelerationStructureBuildInputType::LinearSweptSpheres
                );
                // SAFETY: the type of the input says that it holds linear
                // swept spheres.
                let raw = unsafe { input.anon0.linearSweptSpheres };
                let buffers = [&data.spheres.positions, &data.spheres.radii, &data.indices]
                    .map(Buffer::as_non_null);
                assert_eq!(
                    [
                        raw.vertexPositionBuffers[0].buffer,
                        raw.vertexRadiusBuffers[0].buffer,
                        raw.indexBuffer.buffer
                    ],
                    buffers.map(NonNull::as_ptr)
                );
                assert_eq!((raw.vertexCount, raw.indexCount), (5, 4));
                assert_eq!(
                    (raw.primitiveCount, raw.indexingMode),
                    (primitives, raw_mode)
                );
                assert_eq!(raw.endCapsMode, LinearSweptSpheresEndCapsMode::None);
                assert_eq!(inputs.buffers(), buffers);
                assert_eq!(
                    geometry[0].facts().index_values.as_deref(),
                    Some(&[0, 1, 2, 3][..])
                );
                // SAFETY: the test makes no native call with the geometry.
                let vertices =
                    unsafe { SphereVertices::new(&data.spheres.positions, &data.spheres.radii, 5) };
                // SAFETY: as above.
                let raw = unsafe {
                    AccelerationStructureBuildInputLinearSweptSpheres::new(
                        vertices,
                        &data.indices,
                        4,
                        mode,
                    )
                };
                assert_eq!(raw.facts().index_values, None);
            }
        }

        #[test]
        fn a_device_without_the_features_refuses_the_data() {
            let device = cpu_device();
            let mode = LinearSweptSpheresIndexingMode::Successive;
            for (error, operation, feature) in [
                (
                    SphereData::new(&device, &[[0.0; 3]], &[1.0]).err(),
                    Operation::CreateSphereData,
                    "feature AccelerationStructureSpheres,",
                ),
                (
                    LinearSweptSpheresData::new(&device, &[[0.0; 3]; 2], &[1.0; 2], &[0], mode)
                        .err(),
                    Operation::CreateLinearSweptSpheresData,
                    "feature AccelerationStructureLinearSweptSpheres,",
                ),
            ] {
                let error = error.expect("the CPU device has no spheres");
                assert_eq!(error.kind(), ErrorKind::Unsupported);
                assert_eq!(error.operation(), operation);
                assert!(error.to_string().contains(feature), "{error}");
            }
        }
    }
}

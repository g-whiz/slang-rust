use slang_rhi::{
    AccelerationStructureBuildInputLinearSweptSpheres, AccelerationStructureBuildInputSpheres,
    AccelerationStructureBuildInputs, DeviceType, LinearSweptSpheresData, SphereData,
};

use super::{geometry_flags, refused};
use crate::acceleration::{
    BUILD_BLAS, Geometries, LinearSweptSpheres, LinearSweptSpheresEndCaps,
    LinearSweptSpheresIndexing, Spheres,
};
use crate::error::{Error, ErrorKind, Result};
use crate::rhi_backend::device::Device;

/// Fails with [`ErrorKind::Unsupported`] on a CUDA device for linear swept
/// spheres in the mode `List` or without end caps, because OptiX takes neither.
///
/// slang-rhi refuses both as well, but its error does not name the geometry.
pub(super) fn check_optix(device_type: DeviceType, geometries: &Geometries<'_>) -> Result<()> {
    if device_type != DeviceType::Cuda {
        return Ok(());
    }
    let Geometries::LinearSweptSpheres(list) = geometries else {
        return Ok(());
    };
    for (position, geometry) in list.iter().enumerate() {
        let (what, instead) = if geometry.data.indexing == LinearSweptSpheresIndexing::List {
            ("the indexing mode List", "Successive")
        } else if geometry.end_caps == LinearSweptSpheresEndCaps::None {
            ("no end caps", "Chained")
        } else {
            continue;
        };
        return Err(Error::new(ErrorKind::Unsupported, BUILD_BLAS).with_detail(format!(
            "the geometry {position} of the bottom-level acceleration structure has {what}, which OptiX does not take on a CUDA device, so use `{instead}`"
        )));
    }
    Ok(())
}

/// Copies the spheres into the data types of slang-rhi, which check them, and
/// runs `f` with the inputs of a build of them.
pub(super) fn with_spheres<R>(
    device: &Device,
    list: &[Spheres<'_>],
    operation: &'static str,
    f: impl FnOnce(AccelerationStructureBuildInputs<'_>) -> Result<R>,
) -> Result<R> {
    let data = list
        .iter()
        .enumerate()
        .map(|(position, geometry)| {
            SphereData::new(
                device.rhi_device(),
                geometry.data.centres,
                geometry.data.radii,
            )
            .map_err(|error| refused(operation, position, error))
        })
        .collect::<Result<Vec<_>>>()?;
    let inputs: Vec<AccelerationStructureBuildInputSpheres<'_>> = list
        .iter()
        .zip(&data)
        .map(|(geometry, data)| {
            AccelerationStructureBuildInputSpheres::from_data(data)
                .with_flags(geometry_flags(geometry.opaque))
        })
        .collect();
    f(AccelerationStructureBuildInputs::Spheres(&inputs))
}

/// Copies the linear swept spheres into the data types of slang-rhi, which
/// check them, and runs `f` with the inputs of a build of them.
pub(super) fn with_linear_swept_spheres<R>(
    device: &Device,
    list: &[LinearSweptSpheres<'_>],
    operation: &'static str,
    f: impl FnOnce(AccelerationStructureBuildInputs<'_>) -> Result<R>,
) -> Result<R> {
    let data = list
        .iter()
        .enumerate()
        .map(|(position, geometry)| {
            LinearSweptSpheresData::new(
                device.rhi_device(),
                geometry.data.vertices.centres,
                geometry.data.vertices.radii,
                geometry.data.indices,
                rhi_indexing(geometry.data.indexing),
            )
            .map_err(|error| refused(operation, position, error))
        })
        .collect::<Result<Vec<_>>>()?;
    let inputs: Vec<AccelerationStructureBuildInputLinearSweptSpheres<'_>> = list
        .iter()
        .zip(&data)
        .map(|(geometry, data)| {
            AccelerationStructureBuildInputLinearSweptSpheres::from_data(data)
                .with_end_caps(rhi_end_caps(geometry.end_caps))
                .with_flags(geometry_flags(geometry.opaque))
        })
        .collect();
    f(AccelerationStructureBuildInputs::LinearSweptSpheres(
        &inputs,
    ))
}

fn rhi_indexing(indexing: LinearSweptSpheresIndexing) -> slang_rhi::LinearSweptSpheresIndexingMode {
    match indexing {
        LinearSweptSpheresIndexing::List => slang_rhi::LinearSweptSpheresIndexingMode::List,
        LinearSweptSpheresIndexing::Successive => {
            slang_rhi::LinearSweptSpheresIndexingMode::Successive
        }
    }
}

fn rhi_end_caps(end_caps: LinearSweptSpheresEndCaps) -> slang_rhi::LinearSweptSpheresEndCaps {
    match end_caps {
        LinearSweptSpheresEndCaps::None => slang_rhi::LinearSweptSpheresEndCaps::None,
        LinearSweptSpheresEndCaps::Chained => slang_rhi::LinearSweptSpheresEndCaps::Chained,
    }
}

#[cfg(test)]
mod tests;

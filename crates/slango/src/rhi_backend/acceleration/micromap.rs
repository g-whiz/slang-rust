use slang_rhi::{
    BufferDesc, BufferUsage, MicromapBuildDesc, MicromapEntry, OpacityMicromapFormat,
    OpacityMicromapLink, OpacityMicromapLinkData, OpacityMicromapSpecialIndex,
};

use super::{failed, refused};
use crate::acceleration::micromap::{MicromapData, OpacityStates};
use crate::acceleration::{BUILD_BLAS, Geometries, OpacityMicromapEntry, OpacityMicromapIndex};
use crate::error::Result;
use crate::rhi_backend::device::Device;
use crate::rhi_backend::error::Call;

/// The micromap of slang-rhi of one geometry of triangles, with what a build
/// and each update of the structure need to link it.
#[derive(Debug)]
pub(super) struct BuiltMicromap {
    micromap: slang_rhi::Micromap,
    link: OpacityMicromapLinkData,
}

impl BuiltMicromap {
    pub(super) fn link(&self, operation: &'static str) -> Result<OpacityMicromapLink<'_>> {
        OpacityMicromapLink::from_data(&self.micromap, &self.link)
            .map_err(|error| failed(operation, error))
    }

    /// Copies the micromap of the geometry at `position` to the device, builds
    /// it, and submits the build.
    ///
    /// The submission is its own, because a structure links only a micromap
    /// that a submitted command buffer has built.
    fn new(device: &Device, position: usize, micromap: MicromapData<'_>) -> Result<Self> {
        let refused = |error| refused(BUILD_BLAS, position, error);
        let failed = |error| failed(BUILD_BLAS, error);
        let rhi = device.rhi_device();
        let entries: Vec<MicromapEntry<'_>> =
            micromap.entries.iter().copied().map(rhi_entry).collect();
        let data = slang_rhi::MicromapData::new(rhi, &entries).map_err(refused)?;
        let indices: Vec<slang_rhi::OpacityMicromapIndex> =
            micromap.indices.iter().copied().map(rhi_index).collect();
        let link = OpacityMicromapLinkData::indexed(rhi, &data, &indices).map_err(refused)?;
        let desc = MicromapBuildDesc::from_data(&data);
        let sizes = rhi.micromap_sizes(&desc).map_err(failed)?;
        let micromap = rhi.create_micromap(sizes.micromap_size()).map_err(failed)?;
        let scratch = rhi
            .create_buffer(
                &BufferDesc::new(sizes.scratch_size().max(1), BufferUsage::UNORDERED_ACCESS),
                None,
            )
            .map_err(failed)?;
        device.submit(BUILD_BLAS, Call::Other, |encoder| {
            encoder.build_micromap(&desc, &micromap, &scratch)
        })?;
        Ok(Self { micromap, link })
    }
}

/// Builds the micromap of each of `geometries`, in their order, with `None`
/// for a geometry without one.
pub(super) fn build(
    device: &Device,
    geometries: &Geometries<'_>,
) -> Result<Vec<Option<BuiltMicromap>>> {
    match geometries {
        Geometries::Triangles(list) => list
            .iter()
            .enumerate()
            .map(|(position, geometry)| {
                geometry
                    .micromap
                    .map(|micromap| BuiltMicromap::new(device, position, micromap))
                    .transpose()
            })
            .collect(),
        Geometries::Aabbs(_) | Geometries::Spheres(_) | Geometries::LinearSweptSpheres(_) => {
            Ok(Vec::new())
        }
    }
}

fn rhi_entry(entry: OpacityMicromapEntry<'_>) -> MicromapEntry<'_> {
    MicromapEntry {
        subdivision_level: entry.level,
        format: match entry.states {
            OpacityStates::Two => OpacityMicromapFormat::TwoState,
            OpacityStates::Four => OpacityMicromapFormat::FourState,
        },
        data: entry.bits,
    }
}

fn rhi_index(index: OpacityMicromapIndex) -> slang_rhi::OpacityMicromapIndex {
    let special = match index {
        OpacityMicromapIndex::Entry(entry) => {
            return slang_rhi::OpacityMicromapIndex::Entry(entry);
        }
        OpacityMicromapIndex::Transparent => OpacityMicromapSpecialIndex::FullyTransparent,
        OpacityMicromapIndex::Opaque => OpacityMicromapSpecialIndex::FullyOpaque,
        OpacityMicromapIndex::UnknownTransparent => {
            OpacityMicromapSpecialIndex::FullyUnknownTransparent
        }
        OpacityMicromapIndex::UnknownOpaque => OpacityMicromapSpecialIndex::FullyUnknownOpaque,
    };
    slang_rhi::OpacityMicromapIndex::Special(special)
}

#[cfg(test)]
mod tests;

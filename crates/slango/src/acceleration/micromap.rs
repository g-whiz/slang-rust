use super::{BlasGeometry, count, invalid};
use crate::error::Result;

/// How many opacity states each micro-triangle of an entry can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OpacityStates {
    Two,
    Four,
}

/// The opacity of the micro-triangles of one triangle, an entry of the
/// micromap of [`BlasGeometry::with_opacity_micromap`].
///
/// The subdivision level `n` divides the triangle into `4^n` micro-triangles
/// of the same size, in the order of the curve that Vulkan and OptiX define.
/// At the level 1, the micro-triangles 0, 2, and 3 are those at the first,
/// second, and third vertex of the triangle, and the micro-triangle 1 is the
/// one in the middle.
///
/// The bits hold 1 or 2 bits for each micro-triangle, from the least
/// significant bit of each byte, so an entry of `b` bits has `4^n * b / 8`
/// bytes and at least 1. Bits of the last byte that belong to no
/// micro-triangle are ignored.
///
/// The largest level depends on the type of the device. It is 3 on Vulkan and
/// 12 on a CUDA device, and [`Blas::new`](crate::Blas::new) fails with
/// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) for an entry
/// above it. Many Vulkan devices take a higher level, but every one with
/// micromaps takes the level 3, and slang-rhi does not report the limit of the
/// device.
///
/// # Examples
///
/// See the example of [`BlasGeometry::with_opacity_micromap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpacityMicromapEntry<'a> {
    pub(crate) level: u32,
    pub(crate) states: OpacityStates,
    pub(crate) bits: &'a [u8],
}

impl<'a> OpacityMicromapEntry<'a> {
    /// Creates an entry of the subdivision level `level` with 1 bit for each
    /// micro-triangle, which is 0 for transparent and 1 for opaque.
    ///
    /// # Examples
    ///
    /// See the example of [`BlasGeometry::with_opacity_micromap`].
    #[must_use]
    pub fn two_state(level: u32, bits: &'a [u8]) -> Self {
        Self {
            level,
            states: OpacityStates::Two,
            bits,
        }
    }

    /// Creates an entry of the subdivision level `level` with 2 bits for each
    /// micro-triangle, which are 0 for transparent, 1 for opaque, 2 for
    /// unknown transparent, and 3 for unknown opaque.
    ///
    /// A hit on an unknown micro-triangle runs the any-hit entry point, or is
    /// a candidate of a ray query, unless the instance flag
    /// [`InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE`](crate::InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE)
    /// makes it transparent or opaque, as its name says. On Vulkan, use the
    /// instance flag and not the ray flag `RAY_FLAG_FORCE_OMM_2_STATE`, because
    /// Slang does not declare the SPIR-V capability that the ray flag needs.
    ///
    /// # Examples
    ///
    /// See the example of [`BlasGeometry::with_opacity_micromap`].
    #[must_use]
    pub fn four_state(level: u32, bits: &'a [u8]) -> Self {
        Self {
            level,
            states: OpacityStates::Four,
            bits,
        }
    }
}

/// The opacity of one triangle of a geometry with a micromap, which names an
/// entry of the micromap or gives the whole triangle one state.
///
/// The enumeration is non-exhaustive, so a later version can add kinds of
/// indices, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`BlasGeometry::with_opacity_micromap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OpacityMicromapIndex {
    /// The triangle has the opacity of the entry at this position.
    Entry(u32),
    /// The whole triangle is transparent, so no ray hits it.
    Transparent,
    /// The whole triangle is opaque.
    Opaque,
    /// A hit on the triangle runs the any-hit entry point, and the triangle is
    /// transparent where the unknown states are resolved without it.
    UnknownTransparent,
    /// A hit on the triangle runs the any-hit entry point, and the triangle is
    /// opaque where the unknown states are resolved without it.
    UnknownOpaque,
}

/// The micromap of a [`BlasGeometry`], whose entries the build checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MicromapData<'a> {
    pub(crate) entries: &'a [OpacityMicromapEntry<'a>],
    pub(crate) indices: &'a [OpacityMicromapIndex],
}

impl<'a> BlasGeometry<'a> {
    /// Returns a copy whose triangles take their opacity from a micromap of
    /// `entries`, so that a ray that crosses a transparent part of a triangle
    /// passes without an any-hit entry point.
    ///
    /// `indices` hold one index for each triangle, and at least one of them
    /// names an entry. Several triangles can name the same entry.
    /// [`OpacityMicromapEntry`] states the largest subdivision level of each
    /// type of device, which is 3 on Vulkan and 12 on CUDA.
    ///
    /// The copy is not opaque, so that a hit on an unknown micro-triangle runs
    /// the any-hit entry point of its hit group, and a later
    /// [`BlasGeometry::with_opaque`] of `true` makes [`Blas::new`] fail. Only a
    /// geometry of triangles takes a micromap.
    ///
    /// [`Blas::update`] keeps the micromap of the build. The geometry that it
    /// takes names none and has [`BlasGeometry::with_opaque`] of `false`.
    ///
    /// The device has to offer [`RayTracingSupport::opacity_micromaps`], and a
    /// ray tracing pipeline that traces the geometry has the flag
    /// [`RayTracingPipelineFlags::OPACITY_MICROMAPS`]. A kernel with a ray
    /// query needs no flag.
    ///
    /// # Examples
    ///
    /// This example builds a structure of three triangles on a device that
    /// offers micromaps. The first triangle is opaque in its middle and
    /// transparent at its three vertices, the second runs the any-hit entry
    /// point at its second vertex only, and the third is transparent. It needs
    /// a GPU driver with ray tracing at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Blas, BlasGeometry, BlasOptions, Device, DeviceOptions, OpacityMicromapEntry,
    ///     OpacityMicromapIndex,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// if device.ray_tracing_support().opacity_micromaps() {
    ///     let vertices = [
    ///         [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0],
    ///         [2.0, 0.0, 1.0], [3.0, 0.0, 1.0], [2.0, 1.0, 1.0],
    ///         [4.0, 0.0, 1.0], [5.0, 0.0, 1.0], [4.0, 1.0, 1.0],
    ///     ];
    ///     let entries = [
    ///         OpacityMicromapEntry::two_state(1, &[0b0010]),
    ///         OpacityMicromapEntry::four_state(1, &[0b01_10_01_01]),
    ///     ];
    ///     let indices = [
    ///         OpacityMicromapIndex::Entry(0),
    ///         OpacityMicromapIndex::Entry(1),
    ///         OpacityMicromapIndex::Transparent,
    ///     ];
    ///     let geometry = BlasGeometry::triangles(&vertices).with_opacity_micromap(&entries, &indices);
    ///     let blas = Blas::new(&device, &[geometry], &BlasOptions::default())?;
    /// #   drop(blas);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// [`Blas::new`]: crate::Blas::new
    /// [`Blas::update`]: crate::Blas::update
    /// [`RayTracingPipelineFlags::OPACITY_MICROMAPS`]: crate::RayTracingPipelineFlags::OPACITY_MICROMAPS
    /// [`RayTracingSupport::opacity_micromaps`]: crate::RayTracingSupport::opacity_micromaps
    #[must_use]
    pub fn with_opacity_micromap(
        self,
        entries: &'a [OpacityMicromapEntry<'a>],
        indices: &'a [OpacityMicromapIndex],
    ) -> Self {
        Self {
            micromap: Some(MicromapData { entries, indices }),
            opaque: false,
            ..self
        }
    }
}

/// Checks what of the micromap of `geometry`, which has `triangle_count`
/// triangles, does not depend on its entries, and returns the micromap, or
/// `None` for a geometry without one.
pub(super) fn check_micromap<'a>(
    geometry: &BlasGeometry<'a>,
    triangle_count: u32,
    of: &str,
    operation: &'static str,
) -> Result<Option<MicromapData<'a>>> {
    let Some(micromap) = geometry.micromap else {
        return Ok(None);
    };
    let indices = micromap.indices;
    if geometry.opaque {
        return Err(invalid(
            operation,
            format!(
                "{of} has an opacity micromap and is opaque, which exclude each other, so leave out `with_opaque(true)`"
            ),
        ));
    }
    if count(indices.len(), "opacity micromap indices", of, operation)? != triangle_count {
        return Err(invalid(
            operation,
            format!(
                "{of} has {triangle_count} triangles and {} opacity micromap indices, and each triangle takes one",
                indices.len()
            ),
        ));
    }
    if !indices
        .iter()
        .any(|index| matches!(index, OpacityMicromapIndex::Entry(_)))
    {
        return Err(invalid(
            operation,
            format!(
                "no triangle of {of} names an entry of its opacity micromap, so use an opaque geometry without a micromap, or leave the geometry out"
            ),
        ));
    }
    Ok(Some(micromap))
}

#[cfg(test)]
mod tests;

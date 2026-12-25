use std::ptr::NonNull;

use slang_rhi_sys::ITexture;

use crate::error::{Error, Operation, Result};
use crate::sampler::SamplerKind;

/// A range of the mip levels and the layers of a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Subresources {
    pub(crate) mip: u32,
    pub(crate) mip_count: u32,
    pub(crate) layer: u32,
    pub(crate) layer_count: u32,
}

impl Subresources {
    /// Returns the mip level and the layer of the first subresource that the
    /// two ranges have in common.
    pub(crate) fn shared(self, other: Self) -> Option<(u32, u32)> {
        let first = |start: u32, count: u32, other_start: u32, other_count: u32| {
            let first = start.max(other_start);
            (first < start.saturating_add(count) && first < other_start.saturating_add(other_count))
                .then_some(first)
        };
        Some((
            first(self.mip, self.mip_count, other.mip, other.mip_count)?,
            first(self.layer, self.layer_count, other.layer, other.layer_count)?,
        ))
    }

    /// Returns the raw range, whose counts are the numbers themselves and not
    /// the markers of slang-rhi for the rest of a texture.
    pub(crate) fn to_raw(self) -> slang_rhi_sys::SubresourceRange {
        slang_rhi_sys::SubresourceRange {
            layer: self.layer,
            layerCount: self.layer_count,
            mip: self.mip,
            mipCount: self.mip_count,
        }
    }
}

/// How a parameter of a shader uses a part of a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureAccess {
    pub(crate) texture: NonNull<ITexture>,
    pub(crate) range: Subresources,
    /// Whether the parameter lets the shader write the texture.
    pub(crate) writes: bool,
    /// Whether the device blends the texels of the format of the texture.
    pub(crate) filterable: bool,
    /// Whether the texture has a depth format.
    pub(crate) depth: bool,
}

/// Checks that no two of `accesses`, which one dispatch, trace, or render pass
/// makes, need one subresource of a texture both for a read-only and for a
/// read-write parameter, which a texture cannot be in the state for.
pub(crate) fn check_accesses(accesses: &[TextureAccess], operation: Operation) -> Result<()> {
    let conflict = accesses
        .iter()
        .filter(|read| !read.writes)
        .find_map(|read| {
            accesses
                .iter()
                .filter(|write| write.writes && write.texture == read.texture)
                .find_map(|write| read.range.shared(write.range))
        });
    match conflict {
        None => Ok(()),
        Some((mip, layer)) => Err(Error::invalid(
            operation,
            format!(
                "a read-only and a read-write parameter take the mip level {mip} of the layer {layer} of one texture"
            ),
        )),
    }
}

/// Checks that `accesses`, the textures of one bind, have for each of
/// `samplers`, its samplers, a texture that the sampler can validly sample.
///
/// A shader decides which sampler reads which texture, so only a bind in which
/// no pair can be valid is refused. A bind without a read-only texture samples
/// none.
pub(crate) fn check_samplers(
    samplers: &[SamplerKind],
    accesses: &[TextureAccess],
    operation: Operation,
) -> Result<()> {
    let without = |suits: fn(&TextureAccess) -> bool| {
        let mut read = accesses.iter().filter(|access| !access.writes).peekable();
        read.peek().is_some() && !read.any(suits)
    };
    if samplers.iter().any(|sampler| sampler.linear) && without(|access| access.filterable) {
        return Err(Error::invalid(
            operation,
            "a sampler has a linear filter or an anisotropy above 1, and the device filters the format of no texture that the bind reads",
        ));
    }
    if samplers.iter().any(|sampler| sampler.compares) && without(|access| access.depth) {
        return Err(Error::invalid(
            operation,
            "a sampler compares, and no texture that the bind reads has a depth format",
        ));
    }
    Ok(())
}

/// Checks that none of `accesses`, the textures that the shader objects of a
/// render pass bound, has a subresource in common with one of `targets`, the
/// targets of the pass.
pub(crate) fn check_targets_unbound(
    accesses: &[TextureAccess],
    targets: &[(NonNull<ITexture>, Subresources)],
) -> Result<()> {
    let shared = accesses.iter().find_map(|access| {
        targets
            .iter()
            .filter(|(texture, _)| *texture == access.texture)
            .find_map(|(_, range)| access.range.shared(*range))
    });
    match shared {
        None => Ok(()),
        Some((mip, layer)) => Err(Error::invalid(
            Operation::Draw,
            format!(
                "the mip level {mip} of the layer {layer} of a texture that a shader object of the pass binds is also a target of the pass"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::ITexture;

    use super::{
        Subresources, TextureAccess, check_accesses, check_samplers, check_targets_unbound,
    };
    use crate::ErrorKind;
    use crate::error::Operation;
    use crate::sampler::SamplerKind;

    fn texture(address: usize) -> NonNull<ITexture> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn range(mip: u32, mip_count: u32, layer: u32) -> Subresources {
        Subresources {
            mip,
            mip_count,
            layer,
            layer_count: 2,
        }
    }

    fn access(address: usize, range: Subresources, writes: bool) -> TextureAccess {
        TextureAccess {
            texture: texture(address),
            range,
            writes,
            filterable: true,
            depth: false,
        }
    }

    #[test]
    fn a_bind_is_refused_only_when_no_texture_suits_one_of_its_samplers() {
        let texture = |filterable, depth, writes| TextureAccess {
            filterable,
            depth,
            ..access(64, range(0, 1, 0), writes)
        };
        let colour = texture(true, false, false);
        let depth = texture(false, true, false);
        let integer = texture(false, false, false);
        let written = texture(true, true, true);
        let sampler = |linear, compares| SamplerKind { linear, compares };
        let (point, linear, compares) = (
            sampler(false, false),
            sampler(true, false),
            sampler(false, true),
        );
        for (samplers, textures) in [
            (vec![linear, compares, sampler(true, true)], vec![]),
            (vec![linear, compares], vec![written]),
            (vec![point], vec![integer]),
            (vec![linear], vec![integer, colour]),
            (vec![linear, compares], vec![colour, depth]),
            (vec![compares], vec![depth, colour, integer]),
        ] {
            check_samplers(&samplers, &textures, Operation::BindRenderPipeline)
                .unwrap_or_else(|error| panic!("{samplers:?} {textures:?}: {error}"));
        }
        for (samplers, textures, setting) in [
            (vec![point, linear], vec![integer], "a linear filter"),
            (
                vec![linear],
                vec![integer, depth, written],
                "a linear filter",
            ),
            (vec![compares], vec![colour], "a sampler compares"),
            (
                vec![linear, compares],
                vec![colour, written],
                "a sampler compares",
            ),
        ] {
            let error = check_samplers(&samplers, &textures, Operation::BindRenderPipeline)
                .expect_err("no pair is valid");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::BindRenderPipeline);
            assert!(error.to_string().contains(setting), "{error}");
        }
    }

    #[test]
    fn accesses_that_share_no_subresource_or_have_one_kind_go_together() {
        for accesses in [
            vec![],
            vec![
                access(64, range(0, 1, 0), false),
                access(64, range(1, 1, 0), true),
            ],
            vec![
                access(64, range(0, 2, 0), false),
                access(64, range(0, 2, 2), true),
            ],
            vec![
                access(64, range(0, 2, 0), false),
                access(64, range(1, 3, 0), false),
            ],
            vec![
                access(64, range(2, 1, 0), true),
                access(64, range(2, 1, 1), true),
            ],
            vec![
                access(64, range(0, 1, 0), true),
                access(128, range(0, 1, 0), false),
            ],
        ] {
            check_accesses(&accesses, Operation::BindComputePipeline).expect("no conflict");
        }
    }

    #[test]
    fn a_subresource_that_is_read_and_written_is_refused_by_name_in_either_order() {
        let read = access(64, range(0, 3, 0), false);
        let write = access(64, range(2, 1, 1), true);
        for conflict in [[read, write], [write, read]] {
            let mut accesses = vec![access(128, range(0, 1, 0), true)];
            accesses.extend(conflict);
            let error = check_accesses(&accesses, Operation::BindComputePipeline)
                .expect_err("the accesses conflict");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::BindComputePipeline);
            assert!(
                error.to_string().contains("mip level 2 of the layer 1"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_target_is_refused_as_a_bound_texture_only_at_the_same_subresource() {
        let targets = [
            (texture(64), range(1, 1, 0)),
            (texture(128), range(0, 1, 0)),
        ];
        for allowed in [
            access(64, range(0, 1, 0), false),
            access(64, range(2, 4, 0), false),
            access(64, range(1, 1, 2), false),
            access(256, range(1, 1, 0), false),
        ] {
            check_targets_unbound(&[allowed], &targets).expect("no target");
        }
        check_targets_unbound(&[], &targets).expect("no texture");
        for refused in [
            access(64, range(0, 2, 0), false),
            access(64, range(1, 1, 1), true),
            access(128, range(0, 1, 0), false),
        ] {
            let accesses = [access(256, range(0, 1, 0), false), refused];
            let error = check_targets_unbound(&accesses, &targets).expect_err("a target");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Draw);
        }
    }

    #[test]
    fn a_raw_range_gives_every_count_as_a_number() {
        let raw = Subresources {
            mip: 1,
            mip_count: 2,
            layer: 3,
            layer_count: 4,
        }
        .to_raw();
        assert_eq!(
            (raw.mip, raw.mipCount, raw.layer, raw.layerCount),
            (1, 2, 3, 4)
        );
    }
}

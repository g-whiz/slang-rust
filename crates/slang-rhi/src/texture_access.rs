use std::collections::BTreeMap;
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

/// Layers of one mip level, as the first layer and the end of ranges that neither
/// overlap nor touch.
#[derive(Debug, Default)]
struct Layers(BTreeMap<u32, u32>);

impl Layers {
    /// Returns whether all layers from `start` up to `end` are among these.
    fn contains(&self, start: u32, end: u32) -> bool {
        let before = self.0.range(..=start).next_back();
        before.is_some_and(|(_, before_end)| *before_end >= end)
    }

    /// Returns the first layer from `start` up to `end` that is one of these.
    fn first_shared(&self, start: u32, end: u32) -> Option<u32> {
        let before = self.0.range(..=start).next_back();
        if before.is_some_and(|(_, before_end)| *before_end > start) {
            return Some(start);
        }
        self.0.range(start..end).next().map(|(first, _)| *first)
    }

    /// Adds the layers from `start` up to `end`, and joins the ranges that they
    /// overlap or touch into one.
    fn insert(&mut self, mut start: u32, mut end: u32) {
        while let Some((first, last)) = self
            .0
            .range(..=end)
            .next_back()
            .map(|(first, last)| (*first, *last))
            .filter(|(_, last)| *last >= start)
        {
            self.0.remove(&first);
            start = start.min(first);
            end = end.max(last);
        }
        self.0.insert(start, end);
    }
}

/// The subresources of textures that shaders read and those that they write,
/// with the first one that they both read and write.
///
/// A subresource counts once however often it is added, so the size of the value
/// depends on the textures and not on the number of accesses.
#[derive(Debug, Default)]
struct UsedTextures {
    /// The layers of each mip level of each texture that a parameter takes, kept
    /// apart by whether the parameter lets a shader write it.
    layers: BTreeMap<(NonNull<ITexture>, u32, bool), Layers>,
    /// The mip level and the layer of the first conflict.
    conflict: Option<(u32, u32)>,
}

impl UsedTextures {
    fn insert(&mut self, access: &TextureAccess) {
        let TextureAccess {
            texture,
            range,
            writes,
            ..
        } = *access;
        let end = range.layer.saturating_add(range.layer_count);
        for mip in range.mip..range.mip.saturating_add(range.mip_count) {
            let held = self.layers.get(&(texture, mip, writes));
            if held.is_some_and(|layers| layers.contains(range.layer, end)) {
                continue;
            }
            if self.conflict.is_none() {
                self.conflict = self
                    .layers
                    .get(&(texture, mip, !writes))
                    .and_then(|layers| layers.first_shared(range.layer, end))
                    .map(|layer| (mip, layer));
            }
            self.layers
                .entry((texture, mip, writes))
                .or_default()
                .insert(range.layer, end);
        }
    }

    /// Returns an error of `operation` when a shader reads and writes one
    /// subresource, because the subresource cannot be in both states.
    fn check(&self, operation: Operation) -> Result<()> {
        match self.conflict {
            None => Ok(()),
            Some((mip, layer)) => Err(Error::invalid(
                operation,
                format!(
                    "a read-only and a read-write parameter take the mip level {mip} of the layer {layer} of one texture"
                ),
            )),
        }
    }
}

/// Checks that no two of `accesses`, which one bind makes, need one subresource
/// of a texture both for a read-only and for a read-write parameter.
pub(crate) fn check_accesses(accesses: &[TextureAccess], operation: Operation) -> Result<()> {
    let writes = accesses.iter().filter(|access| access.writes).count();
    if writes == 0 || writes == accesses.len() {
        return Ok(());
    }
    let mut used = UsedTextures::default();
    for access in accesses {
        used.insert(access);
    }
    used.check(operation)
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

/// The textures that the successful binds of a render pass left bound, compared
/// with each other and with the targets of the pass as each bind adds them.
#[derive(Debug, Default)]
pub(crate) struct PassTextures {
    /// The parts of textures that the pass draws into.
    targets: Vec<(NonNull<ITexture>, Subresources)>,
    used: UsedTextures,
    /// The mip level and the layer of the first texture that is also a target.
    bound_target: Option<(u32, u32)>,
}

impl PassTextures {
    /// Returns the record of a pass that has bound no texture and draws into
    /// `targets`.
    pub(crate) fn new(targets: Vec<(NonNull<ITexture>, Subresources)>) -> Self {
        Self {
            targets,
            ..Self::default()
        }
    }

    /// Adds the textures `accesses` of a bind that succeeded.
    pub(crate) fn extend(&mut self, accesses: &[TextureAccess]) {
        for access in accesses {
            if self.bound_target.is_none() {
                self.bound_target = self
                    .targets
                    .iter()
                    .filter(|(texture, _)| *texture == access.texture)
                    .find_map(|(_, range)| access.range.shared(*range));
            }
            self.used.insert(access);
        }
    }

    /// Checks that the draw `operation` can use the textures: none has a
    /// subresource in common with a target of the pass, and no shader reads and
    /// writes one subresource.
    pub(crate) fn check_draw(&self, operation: Operation) -> Result<()> {
        if let Some((mip, layer)) = self.bound_target {
            return Err(Error::invalid(
                operation,
                format!(
                    "the mip level {mip} of the layer {layer} of a texture that a shader object of the pass binds is also a target of the pass"
                ),
            ));
        }
        self.used.check(operation)
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::ITexture;

    use super::{
        Layers, PassTextures, Subresources, TextureAccess, check_accesses, check_samplers,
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
            let mut textures = PassTextures::new(targets.to_vec());
            textures.extend(&[allowed]);
            textures.check_draw(Operation::Draw).expect("no target");
        }
        PassTextures::new(targets.to_vec())
            .check_draw(Operation::Draw)
            .expect("no texture");
        for refused in [
            access(64, range(0, 2, 0), false),
            access(64, range(1, 1, 1), true),
            access(128, range(0, 1, 0), false),
        ] {
            let mut textures = PassTextures::new(targets.to_vec());
            textures.extend(&[access(256, range(0, 1, 0), false), refused]);
            let error = textures.check_draw(Operation::Draw).expect_err("a target");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Draw);
        }
    }

    #[test]
    fn a_pass_reports_its_first_conflicts_at_each_draw_and_the_target_before_the_other() {
        let mut textures = PassTextures::new(vec![(texture(64), range(1, 1, 0))]);
        let text = |textures: &PassTextures| {
            textures
                .check_draw(Operation::Draw)
                .err()
                .map_or_else(String::new, |error| error.to_string())
        };
        textures.extend(&[access(128, range(0, 3, 0), false)]);
        assert_eq!(text(&textures), "");
        textures.extend(&[access(128, range(2, 1, 1), true)]);
        for _ in 0..2 {
            assert!(
                text(&textures).ends_with("take the mip level 2 of the layer 1 of one texture"),
                "{}",
                text(&textures)
            );
        }
        textures.extend(&[access(128, range(0, 1, 0), true)]);
        assert!(text(&textures).contains("mip level 2 of the layer 1"));
        textures.extend(&[access(64, range(0, 2, 1), false)]);
        for _ in 0..2 {
            assert!(
                text(&textures).contains("the mip level 1 of the layer 1 of a texture"),
                "{}",
                text(&textures)
            );
        }
    }

    #[test]
    fn a_pass_holds_as_much_after_many_binds_of_the_same_textures_as_after_one() {
        let mut textures = PassTextures::new(vec![(texture(64), range(0, 1, 0))]);
        let bind: Vec<TextureAccess> = (0..10)
            .flat_map(|layer| {
                [
                    access(128, range(0, 1, layer), false),
                    access(128, range(1, 1, layer), true),
                    access(256, range(0, 2, 2 * layer), false),
                ]
            })
            .collect();
        for _ in 0..5 {
            textures.extend(&bind);
            assert_eq!(textures.used.layers.len(), 4);
            for layers in textures.used.layers.values() {
                assert_eq!(layers.0.len(), 1);
            }
        }
        textures.check_draw(Operation::Draw).expect("no conflict");
    }

    #[test]
    fn layers_join_what_overlaps_or_touches_and_find_the_first_shared_one() {
        let mut layers = Layers::default();
        assert_eq!(layers.first_shared(0, 9), None);
        for (start, end) in [(8, 10), (2, 4), (5, 6)] {
            layers.insert(start, end);
        }
        assert_eq!(layers.0.len(), 3);
        for (start, end, contained) in [
            (8, 10, true),
            (9, 10, true),
            (2, 3, true),
            (2, 6, false),
            (9, 11, false),
            (0, 1, false),
        ] {
            assert_eq!(layers.contains(start, end), contained, "{start}..{end}");
        }
        for (start, end, shared) in [
            (0, 2, None),
            (0, 3, Some(2)),
            (3, 9, Some(3)),
            (4, 5, None),
            (4, 9, Some(5)),
            (6, 8, None),
            (9, 20, Some(9)),
            (10, 20, None),
        ] {
            assert_eq!(layers.first_shared(start, end), shared, "{start}..{end}");
        }
        layers.insert(4, 5);
        assert_eq!(layers.0.iter().collect::<Vec<_>>(), [(&2, &6), (&8, &10)]);
        layers.insert(3, 4);
        assert_eq!(layers.0.len(), 2);
        layers.insert(1, 12);
        assert_eq!(layers.0.iter().collect::<Vec<_>>(), [(&1, &12)]);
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

use std::fmt;
use std::ops::Range;

use super::{TexelKind, TextureFormat, TextureShape};
use crate::backend;
use crate::call::Subject;
use crate::error::Result;
use crate::layout::Access;

/// The type of a texture parameter: its shape, the scalar type of its
/// elements, and whether the shader can write it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureType {
    pub(crate) shape: TextureShape,
    pub(crate) kind: TexelKind,
    pub(crate) access: Access,
}

impl TextureType {
    /// Returns the part of the Slang name of the type before that of the shape.
    pub(crate) fn prefix(self) -> &'static str {
        match self.access {
            Access::ReadOnly => "",
            Access::ReadWrite => "RW",
        }
    }
}

impl fmt::Display for TextureType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.prefix(), self.shape.slang_name())
    }
}

/// The facts of a bound texture that the checks of a call read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureFacts {
    pub(crate) shape: TextureShape,
    pub(crate) format: TextureFormat,
    pub(crate) sampleable: bool,
    /// Whether a shader can write the texture.
    pub(crate) storage: bool,
    /// Whether the device can filter the texels of the format.
    pub(crate) filterable: bool,
    /// The first mip level of the texture that the handle covers.
    pub(crate) first_level: u32,
    /// The number of mip levels that the handle covers.
    pub(crate) levels: u32,
    /// The identity of the texture, which every handle to it shares.
    pub(crate) identity: usize,
}

/// The facts of a bound sampler that the checks of a call read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SamplerFacts {
    /// Whether the sampler filters texels or mip levels.
    pub(crate) linear: bool,
    pub(crate) compares: bool,
}

impl TextureFacts {
    /// Returns the mip levels of the texture that the handle covers.
    pub(crate) fn mip_levels(&self) -> Range<u32> {
        self.first_level..self.first_level + self.levels
    }
}

/// Returns the first mip level that is in both ranges.
pub(crate) fn shared_level(left: &Range<u32>, right: &Range<u32>) -> Option<u32> {
    let level = left.start.max(right.start);
    (level < left.end.min(right.end)).then_some(level)
}

#[cfg(test)]
impl TextureFacts {
    /// A whole two-dimensional texture of one mip level that every parameter
    /// and sampler of floating-point numbers takes.
    pub(crate) const PLAIN: Self = Self {
        shape: TextureShape::D2,
        format: TextureFormat::Rgba8Unorm,
        sampleable: true,
        storage: true,
        filterable: true,
        first_level: 0,
        levels: 1,
        identity: 1,
    };
}

#[cfg(test)]
impl SamplerFacts {
    /// A sampler that neither filters nor compares.
    pub(crate) const NEAREST: Self = Self {
        linear: false,
        compares: false,
    };
}

/// Checks that the texture `bound` suits the parameter of the type `declared`
/// at `path`.
pub(crate) fn check_bound_texture(
    subject: Subject<'_>,
    path: &str,
    declared: TextureType,
    bound: &TextureFacts,
) -> Result<()> {
    if bound.shape != declared.shape {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} is a `{declared}`, and the bound texture is a `{}`",
            bound.shape.slang_name()
        )));
    }
    let kind = bound.format.kind();
    if kind != declared.kind {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} has elements of the scalar type `{}`, and a shader reads the format {:?} of the bound texture as `{}`",
            declared.kind.slang_name(),
            bound.format,
            kind.slang_name()
        )));
    }
    let runner = subject.runner();
    match declared.access {
        Access::ReadOnly if !bound.sampleable => Err(subject.invalid(format!(
            "the texture bound to the parameter `{path}` of {subject} lacks the usage {}, which {runner} needs to sample it",
            backend::SAMPLE_USAGE
        ))),
        Access::ReadWrite if !bound.storage => Err(subject.invalid(format!(
            "the texture bound to the parameter `{path}` of {subject} was created without `TextureOptions::with_storage`, which {runner} needs to write it"
        ))),
        Access::ReadWrite if bound.levels != 1 => Err(subject.invalid(format!(
            "the texture bound to the parameter `{path}` of {subject} has {} mip levels, and a `{declared}` takes one, so bind the handle that `Texture::level` returns",
            bound.levels
        ))),
        Access::ReadOnly | Access::ReadWrite => Ok(()),
    }
}

/// Checks that the sampler `bound` compares exactly when the parameter at
/// `path` does, as `compares` says.
pub(crate) fn check_bound_sampler(
    subject: Subject<'_>,
    path: &str,
    compares: bool,
    bound: SamplerFacts,
) -> Result<()> {
    let detail = match (compares, bound.compares) {
        (true, false) => {
            "is a `SamplerComparisonState`, and the options of the bound sampler have no comparison"
        }
        (false, true) => {
            "is a `SamplerState`, and the options of the bound sampler have a comparison"
        }
        (true, true) | (false, false) => return Ok(()),
    };
    Err(subject.invalid(format!("the parameter `{path}` of {subject} {detail}")))
}

/// A used texture parameter with its path, its access, and the texture that it
/// gets.
pub(crate) type UsedTexture<'p> = (&'p str, Access, TextureFacts);

/// Checks that no mip level of one texture goes to a parameter that the shader
/// only reads and to one that it writes, where `textures` are the used
/// parameters of `subject`.
///
/// A mip level is in one state for the whole of a dispatch or a draw, and no
/// state serves both. Every handle holds all layers of its mip levels, so two
/// handles that share a level share its layers.
pub(crate) fn check_shared_levels(
    subject: Subject<'_>,
    textures: &[UsedTexture<'_>],
) -> Result<()> {
    let of = |access: Access| {
        textures
            .iter()
            .filter(move |(_, declared, _)| *declared == access)
    };
    for (read_only, _, read) in of(Access::ReadOnly) {
        for (read_write, _, written) in of(Access::ReadWrite) {
            let shared = (read.identity == written.identity)
                .then(|| shared_level(&read.mip_levels(), &written.mip_levels()))
                .flatten();
            if let Some(level) = shared {
                let request = subject.request();
                return Err(subject.invalid(format!(
                    "the mip level {level} of one texture is bound to the read-only parameter `{read_only}` and to the read-write parameter `{read_write}` of {subject}, and a mip level cannot be both read only and written in one {request}, so bind separate levels or textures"
                )));
            }
        }
    }
    Ok(())
}

/// Checks that each of the used samplers `samplers` can sample at least one of
/// the used read-only `textures` of `subject`, when there is one.
///
/// Only the shader decides which sampler meets which texture, so a request in
/// which some pair is valid passes.
pub(crate) fn check_pairs(
    subject: Subject<'_>,
    textures: &[UsedTexture<'_>],
    samplers: &[(&str, SamplerFacts)],
) -> Result<()> {
    let mut read_only = textures
        .iter()
        .filter(|(_, access, _)| *access == Access::ReadOnly);
    let Some((first, _, facts)) = read_only.clone().next() else {
        return Ok(());
    };
    let some =
        |wanted: fn(&TextureFacts) -> bool| read_only.clone().any(|(_, _, facts)| wanted(facts));
    let any_filterable = some(|facts| facts.filterable);
    let any_depth = read_only.any(|(_, _, facts)| facts.format.is_depth());
    for (sampler, SamplerFacts { linear, compares }) in samplers {
        let problem = if *linear && !any_filterable {
            "filters texels, and the device cannot filter those of any texture"
        } else if *compares && !any_depth {
            "compares depths, and no texture has a depth format among those"
        } else {
            continue;
        };
        return Err(subject.invalid(format!(
            "the sampler bound to the parameter `{sampler}` of {subject} {problem} that the {} samples, such as the one of the format {:?} bound to the parameter `{first}`",
            subject.request(),
            facts.format
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        SamplerFacts, TextureFacts, TextureType, UsedTexture, check_bound_sampler,
        check_bound_texture, check_pairs, check_shared_levels,
    };
    use crate::call::Subject;
    use crate::error::{ErrorKind, Result};
    use crate::layout::Access;
    use crate::texture::{TexelKind, TextureFormat, TextureShape};

    const KERNEL: Subject<'static> = Subject::Kernel("blur");

    const TEXTURE: TextureFacts = TextureFacts::PLAIN;

    fn rejection(result: Result<()>) -> String {
        let error = result.expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        error.to_string()
    }

    fn declared(shape: TextureShape, kind: TexelKind, access: Access) -> TextureType {
        TextureType {
            shape,
            kind,
            access,
        }
    }

    #[test]
    fn a_texture_of_the_shape_and_the_numbers_of_its_parameter_is_accepted() {
        for access in [Access::ReadOnly, Access::ReadWrite] {
            let ty = declared(TextureShape::D2, TexelKind::Float, access);
            check_bound_texture(KERNEL, "image", ty, &TEXTURE).expect("it matches");
        }
        let depth = TextureFacts {
            format: TextureFormat::Depth32Float,
            storage: false,
            ..TEXTURE
        };
        let ty = declared(TextureShape::D2, TexelKind::Float, Access::ReadOnly);
        check_bound_texture(KERNEL, "image", ty, &depth).expect("a shader reads depths");
    }

    #[test]
    fn each_mismatch_of_a_texture_names_its_parameter() {
        let read = declared(TextureShape::D2, TexelKind::Float, Access::ReadOnly);
        let write = TextureType {
            access: Access::ReadWrite,
            ..read
        };
        let cases = [
            (
                write,
                TextureFacts {
                    shape: TextureShape::D3,
                    ..TEXTURE
                },
                "is a `RWTexture2D`, and the bound texture is a `Texture3D`",
            ),
            (
                read,
                TextureFacts {
                    format: TextureFormat::R32Uint,
                    ..TEXTURE
                },
                "has elements of the scalar type `float`, and a shader reads the format R32Uint of the bound texture as `uint`",
            ),
            (
                read,
                TextureFacts {
                    sampleable: false,
                    ..TEXTURE
                },
                crate::backend::SAMPLE_USAGE,
            ),
            (
                write,
                TextureFacts {
                    storage: false,
                    ..TEXTURE
                },
                "without `TextureOptions::with_storage`",
            ),
            (
                write,
                TextureFacts {
                    levels: 3,
                    ..TEXTURE
                },
                "has 3 mip levels, and a `RWTexture2D` takes one",
            ),
        ];
        for (ty, facts, text) in cases {
            let error = rejection(check_bound_texture(KERNEL, "image", ty, &facts));
            assert!(
                error.contains("the parameter `image` of the kernel `blur`"),
                "{error}"
            );
            assert!(error.contains(text), "{error}");
        }
    }

    #[test]
    fn a_sampler_compares_exactly_when_its_parameter_does() {
        let sampler = |compares| SamplerFacts {
            linear: false,
            compares,
        };
        for compares in [true, false] {
            check_bound_sampler(KERNEL, "pick", compares, sampler(compares)).expect("a match");
            let error = rejection(check_bound_sampler(
                KERNEL,
                "pick",
                compares,
                sampler(!compares),
            ));
            assert!(error.contains("the parameter `pick`"), "{error}");
        }
    }

    fn levels(identity: usize, first_level: u32, levels: u32) -> TextureFacts {
        TextureFacts {
            first_level,
            levels,
            identity,
            ..TEXTURE
        }
    }

    #[test]
    fn a_level_that_is_read_and_written_is_refused_by_both_parameters() {
        let conflict: [UsedTexture<'_>; 3] = [
            ("target", Access::ReadWrite, levels(1, 2, 1)),
            ("other", Access::ReadOnly, levels(2, 2, 1)),
            ("source", Access::ReadOnly, levels(1, 1, 3)),
        ];
        let error = rejection(check_shared_levels(KERNEL, &conflict));
        assert!(
            error.contains(
                "the mip level 2 of one texture is bound to the read-only parameter `source` and to the read-write parameter `target` of the kernel `blur`"
            ),
            "{error}"
        );
        for allowed in [
            [
                ("source", Access::ReadOnly, levels(1, 0, 1)),
                ("target", Access::ReadWrite, levels(1, 1, 1)),
            ],
            [
                ("source", Access::ReadOnly, levels(1, 2, 2)),
                ("target", Access::ReadWrite, levels(1, 1, 1)),
            ],
            [
                ("source", Access::ReadOnly, levels(1, 0, 1)),
                ("target", Access::ReadWrite, levels(2, 0, 1)),
            ],
            [
                ("first", Access::ReadWrite, levels(1, 0, 1)),
                ("second", Access::ReadWrite, levels(1, 0, 1)),
            ],
            [
                ("first", Access::ReadOnly, levels(1, 0, 3)),
                ("second", Access::ReadOnly, levels(1, 0, 1)),
            ],
        ] {
            check_shared_levels(KERNEL, &allowed).expect("no level is read and written");
        }
    }

    #[test]
    fn a_sampler_is_refused_only_when_it_can_sample_no_texture() {
        let colour = ("colour", Access::ReadOnly, TEXTURE);
        let ids = (
            "ids",
            Access::ReadOnly,
            TextureFacts {
                format: TextureFormat::R32Uint,
                filterable: false,
                ..TEXTURE
            },
        );
        let shadow = (
            "shadow",
            Access::ReadOnly,
            TextureFacts {
                format: TextureFormat::Depth32Float,
                ..TEXTURE
            },
        );
        let written = ("target", Access::ReadWrite, ids.2);
        let sampler = |linear, compares| [("pick", SamplerFacts { linear, compares })];
        for (textures, samplers) in [
            (vec![], sampler(true, true)),
            (vec![written], sampler(true, true)),
            (vec![ids], sampler(false, false)),
            (vec![ids, colour], sampler(true, false)),
            (vec![colour, shadow], sampler(true, true)),
        ] {
            check_pairs(KERNEL, &textures, &samplers).expect("a pair can be valid");
        }
        for (textures, samplers, text) in [
            (vec![ids, written], sampler(true, false), "filters texels"),
            (vec![colour, ids], sampler(false, true), "compares depths"),
        ] {
            let error = rejection(check_pairs(KERNEL, &textures, &samplers));
            assert!(
                error.contains("the sampler bound to the parameter `pick` of the kernel `blur`"),
                "{error}"
            );
            assert!(error.contains(text), "{error}");
            assert!(error.contains(&format!("`{}`", textures[0].0)), "{error}");
        }
    }
}

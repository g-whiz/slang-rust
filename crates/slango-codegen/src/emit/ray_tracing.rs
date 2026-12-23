use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use slango::__private::{RayTracingEntryPoint, RayTracingInterface, RayTracingStage};

use super::types::Inputs;
use super::{Plan, plan_arguments};
use crate::error::Result;
use crate::names::{Scope, upper_camel_case};

const STAGES: [RayTracingStage; 6] = [
    RayTracingStage::RayGeneration,
    RayTracingStage::Miss,
    RayTracingStage::ClosestHit,
    RayTracingStage::AnyHit,
    RayTracingStage::Intersection,
    RayTracingStage::Callable,
];

/// Returns the name of the enumeration of a stage and the words that name the
/// stage in the documentation and in an error.
const fn names(stage: RayTracingStage) -> (&'static str, &'static str) {
    match stage {
        RayTracingStage::RayGeneration => ("RayGeneration", "ray generation"),
        RayTracingStage::Miss => ("Miss", "miss"),
        RayTracingStage::ClosestHit => ("ClosestHit", "closest-hit"),
        RayTracingStage::AnyHit => ("AnyHit", "any-hit"),
        RayTracingStage::Intersection => ("Intersection", "intersection"),
        RayTracingStage::Callable => ("Callable", "callable"),
    }
}

/// Returns the type of the enumeration of a stage.
fn type_of(stage: RayTracingStage) -> Ident {
    format_ident!("{}", names(stage).0)
}

/// Returns the type of the enumeration of a stage, or `None` for a module
/// with no entry point of the stage, which gets no enumeration.
fn type_if_present(entry_points: &[RayTracingEntryPoint], stage: RayTracingStage) -> Option<Ident> {
    entry_points
        .iter()
        .any(|entry_point| entry_point.stage == stage)
        .then(|| type_of(stage))
}

/// Returns the items for the ray tracing pipelines of a module with a ray
/// generation entry point, all inside the helper macro of the backend rhi,
/// because the backend wgpu has no ray tracing pipelines. Their names are
/// taken in `types`, and that of the method of `Shader` in `shader_items`.
pub(super) fn items(
    ray_tracing: &RayTracingInterface,
    types: &mut Scope,
    shader_items: &mut Scope,
) -> Result<TokenStream> {
    let entry_points = &ray_tracing.entry_points;
    let mut enumerations = Vec::new();
    for stage in STAGES {
        let (name, words) = names(stage);
        let of_stage: Vec<&RayTracingEntryPoint> = entry_points
            .iter()
            .filter(|entry_point| entry_point.stage == stage)
            .collect();
        if !of_stage.is_empty() {
            let owner = format!("the enumeration `{name}` of the {words} entry points");
            let type_name = types.take(name.to_owned(), owner)?;
            enumerations.push(enumeration(&type_name, words, &of_stage)?);
        }
    }
    let mut take = |name: &str| {
        types.take(
            name.to_owned(),
            format!("the struct `{name}` of the ray tracing pipelines"),
        )
    };
    let hit_group = HitGroupParts::of(entry_points);
    if hit_group.is_some() {
        take("HitGroup")?;
    }
    take("RayTracingDesc")?;
    let args_name = take("RayTracingArgs")?;
    take("RayTracingPipeline")?;
    shader_items.take(
        "ray_tracing_pipeline".to_owned(),
        "the method `ray_tracing_pipeline` of `Shader`".to_owned(),
    )?;

    let hit_group_struct = hit_group.as_ref().map(HitGroupParts::declaration);
    let desc_parts = DescParts::of(entry_points, hit_group.as_ref());
    let desc = desc(&desc_parts.fields);
    let pipeline = pipeline(
        &args_name,
        &plan_arguments(Inputs::of_ray_tracing(ray_tracing))?,
    );
    let method = pipeline_method(&desc_parts.calls);
    Ok(quote! {
        ::slango::__private::rhi_only! {
            #(#enumerations)*

            #hit_group_struct

            #desc

            #pipeline

            #method
        }
    })
}

fn enumeration(
    type_name: &Ident,
    words: &str,
    entry_points: &[&RayTracingEntryPoint],
) -> Result<TokenStream> {
    let mut scope = Scope::default();
    let mut variants = Vec::with_capacity(entry_points.len());
    let mut names = Vec::with_capacity(entry_points.len());
    for entry_point in entry_points {
        let slang_name = &entry_point.name;
        let variant = scope.take(
            upper_camel_case(slang_name),
            format!("the {words} entry point `{slang_name}`"),
        )?;
        let doc = format!(" The entry point `{slang_name}`.");
        variants.push(quote! {
            #[doc = #doc]
            #variant,
        });
        names.push(quote!(Self::#variant => #slang_name,));
    }
    let doc = format!(" The {words} entry points of the module.");
    Ok(quote! {
        #[doc = #doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum #type_name {
            #(#variants)*
        }

        impl #type_name {
            /// Returns the name of the entry point in the Slang module.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    #(#names)*
                }
            }
        }
    })
}

/// The fields of `HitGroup` for the stages that the module has, and the
/// statements that pass each to the hit group of `slango`.
struct HitGroupParts {
    fields: Vec<TokenStream>,
    calls: Vec<TokenStream>,
}

impl HitGroupParts {
    /// Returns the parts, or `None` for a module with no entry point that a
    /// hit group could name.
    fn of(entry_points: &[RayTracingEntryPoint]) -> Option<Self> {
        let mut parts = Self {
            fields: Vec::new(),
            calls: Vec::new(),
        };
        if let Some(closest_hit) = type_if_present(entry_points, RayTracingStage::ClosestHit) {
            parts.fields.push(quote! {
                /// The entry point that runs for the closest hit of a ray.
                pub closest_hit: ::core::option::Option<#closest_hit>,
            });
            parts.calls.push(quote! {
                if let ::core::option::Option::Some(entry) = group.closest_hit {
                    hit_group = hit_group.with_closest_hit(entry.name());
                }
            });
        }
        if let Some(any_hit) = type_if_present(entry_points, RayTracingStage::AnyHit) {
            parts.fields.push(quote! {
                /// The entry point that runs for each possible hit of a ray
                /// and can reject it.
                pub any_hit: ::core::option::Option<#any_hit>,
            });
            parts.calls.push(quote! {
                if let ::core::option::Option::Some(entry) = group.any_hit {
                    hit_group = hit_group.with_any_hit(entry.name());
                }
            });
        }
        if let Some(intersection) = type_if_present(entry_points, RayTracingStage::Intersection) {
            parts.fields.push(quote! {
                /// The entry point that finds the hits of a ray with a box.
                pub intersection: ::core::option::Option<#intersection>,
            });
            parts.calls.push(quote! {
                if let ::core::option::Option::Some(entry) = group.intersection {
                    hit_group = hit_group.with_intersection(entry.name());
                }
            });
        }
        (!parts.fields.is_empty()).then_some(parts)
    }

    fn declaration(&self) -> TokenStream {
        let fields = &self.fields;
        quote! {
            /// A hit group of a ray tracing pipeline.
            ///
            /// A group names at least one entry point. A group for triangles
            /// names a closest-hit entry point, an any-hit entry point, or
            /// both, and a group for axis-aligned boxes also names an
            /// intersection entry point.
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub struct HitGroup<'a> {
                /// The name of the group, which differs from the name of
                /// every other group and of every entry point of the
                /// pipeline.
                pub name: &'a str,
                #(#fields)*
            }
        }
    }

    fn statements(&self) -> TokenStream {
        let calls = &self.calls;
        quote! {
            for group in desc.hit_groups {
                let mut hit_group = ::slango::HitGroup::new(group.name);
                #(#calls)*
                builder = builder.hit_group(hit_group);
            }
        }
    }
}

/// The fields of `RayTracingDesc` that only some modules have, and the
/// statements that pass each to the builder of `slango`.
struct DescParts {
    fields: Vec<TokenStream>,
    calls: Vec<TokenStream>,
}

impl DescParts {
    fn of(entry_points: &[RayTracingEntryPoint], hit_group: Option<&HitGroupParts>) -> Self {
        let mut parts = Self {
            fields: Vec::new(),
            calls: Vec::new(),
        };
        if let Some(miss) = type_if_present(entry_points, RayTracingStage::Miss) {
            parts.fields.push(quote! {
                /// The miss entry points. The position of an entry point, from
                /// 0, is the index that `TraceRay` takes as `MissShaderIndex`.
                pub miss: &'a [#miss],
            });
            parts.calls.push(quote! {
                for entry in desc.miss {
                    builder = builder.miss(entry.name());
                }
            });
        }
        if let Some(callable) = type_if_present(entry_points, RayTracingStage::Callable) {
            parts.fields.push(quote! {
                /// The callable entry points. The position of an entry point,
                /// from 0, is the index that `CallShader` takes.
                pub callable: &'a [#callable],
            });
            parts.calls.push(quote! {
                for entry in desc.callable {
                    builder = builder.callable(entry.name());
                }
            });
        }
        if let Some(hit_group) = hit_group {
            parts.fields.push(quote! {
                /// The hit groups, in the order of the shader table.
                ///
                /// The position of a group, from 0, is the index of its record
                /// in the shader table. The offset of the hit group of an
                /// instance counts in this order, and to it a ray adds
                /// `RayContributionToHitGroupIndex` and the index of the
                /// geometry times
                /// `MultiplierForGeometryContributionToHitGroupIndex`. An order
                /// that does not match the offsets of the instances is not
                /// detected and gives a wrong image.
                pub hit_groups: &'a [HitGroup<'a>],
            });
            parts.calls.push(hit_group.statements());
        }
        parts
    }
}

/// Returns the struct `RayTracingDesc`, whose documentation states what
/// neither the types nor `slango` check.
fn desc(fields: &[TokenStream]) -> TokenStream {
    let ray_generation = type_of(RayTracingStage::RayGeneration);
    quote! {
        /// The entry points, hit groups, and limits of a ray tracing
        /// pipeline.
        #[derive(Clone, Copy, Debug)]
        pub struct RayTracingDesc<'a> {
            /// The ray generation entry points, at least one.
            pub ray_generation: &'a [#ray_generation],
            #(#fields)*
            /// The size in bytes of the largest ray payload, at least 4 and
            /// a multiple of 4.
            ///
            /// Slang reports no size that could check it, and a value that
            /// is too small is not valid use of the graphics API and can
            /// pass without an error. On Direct3D 12, a payload structure
            /// carries `[raypayload]` and an access qualifier on each field.
            pub max_payload_size: u32,
            /// The size in bytes of the largest hit attributes, from 4 to 32
            /// and a multiple of 4.
            ///
            /// The barycentric coordinates of a triangle take 8 bytes. A
            /// value that is too small is not detected.
            pub max_attribute_size: u32,
            /// The depth of `TraceRay` calls.
            ///
            /// With 1, only the ray generation entry point traces rays, and
            /// with 2, an entry point that such a ray runs can trace one
            /// more. The value is not checked against the device. Every
            /// Vulkan device allows at least 1, and Direct3D 12 allows 31.
            pub max_recursion: u32,
        }
    }
}

/// Returns the arguments struct of a trace and the struct
/// `RayTracingPipeline`.
fn pipeline(args_name: &Ident, plan: &Plan) -> TokenStream {
    let declarations = plan.declarations();
    let lifetime = plan.lifetime();
    let elided = plan.elided();
    let use_args = plan.use_args(args_name);
    let calls = &plan.calls;
    let ray_generation = type_of(RayTracingStage::RayGeneration);
    quote! {
        /// The arguments of a trace, one field for each global parameter of
        /// the module.
        #[derive(Clone, Copy, Debug)]
        pub struct #args_name #lifetime {
            #declarations
        }

        /// A ray tracing pipeline of the module, created by
        /// [`Shader::ray_tracing_pipeline`].
        #[derive(Clone, Debug)]
        pub struct RayTracingPipeline {
            pipeline: ::slango::RayTracingPipeline,
        }

        impl RayTracingPipeline {
            /// Traces `size[0]` by `size[1]` by `size[2]` rays from a ray
            /// generation entry point of the pipeline, without waiting for
            /// the device to finish. An extent of 0 along any axis runs
            /// nothing.
            ///
            /// # Errors
            ///
            /// Returns an error of one of these kinds:
            ///
            /// - [`InvalidArgument`](::slango::ErrorKind::InvalidArgument)
            ///   when the pipeline does not name the entry point, when an
            ///   argument does not suit its parameter, or when the size
            ///   exceeds a limit.
            /// - [`UnsupportedParameter`](::slango::ErrorKind::UnsupportedParameter)
            ///   when the reflected layout of a plain value does not hold
            ///   the value.
            /// - [`Backend`](::slango::ErrorKind::Backend) when the backend
            ///   fails.
            pub fn trace(
                &self,
                ray_generation: #ray_generation,
                args: &#args_name #elided,
                size: [u32; 3],
            ) -> ::slango::Result<()> {
                #use_args
                self.pipeline.trace(ray_generation.name()) #(#calls)* .dispatch(size)
            }

            /// Returns the pipeline of `slango`, for a trace that sets its
            /// parameters by name.
            #[must_use]
            pub fn pipeline(&self) -> &::slango::RayTracingPipeline {
                &self.pipeline
            }
        }
    }
}

/// Returns the method of `Shader` that passes each field of a
/// `RayTracingDesc` to the builder of `slango`.
fn pipeline_method(calls: &[TokenStream]) -> TokenStream {
    quote! {
        impl Shader {
            /// Creates a ray tracing pipeline and its shader table.
            ///
            /// # Errors
            ///
            /// Returns the errors of
            /// [`RayTracingPipelineBuilder::build`](::slango::RayTracingPipelineBuilder::build),
            /// such as one of the kind
            /// [`Unsupported`](::slango::ErrorKind::Unsupported) when the
            /// device offers no ray tracing pipelines.
            pub fn ray_tracing_pipeline(
                &self,
                desc: &RayTracingDesc<'_>,
            ) -> ::slango::Result<RayTracingPipeline> {
                let mut builder = self.module.ray_tracing_pipeline();
                for entry in desc.ray_generation {
                    builder = builder.ray_generation(entry.name());
                }
                #(#calls)*
                let pipeline = builder
                    .max_payload_size(desc.max_payload_size)
                    .max_attribute_size(desc.max_attribute_size)
                    .max_recursion(desc.max_recursion)
                    .build()?;
                ::core::result::Result::Ok(RayTracingPipeline { pipeline })
            }
        }
    }
}

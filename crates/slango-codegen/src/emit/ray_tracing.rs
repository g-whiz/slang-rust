use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use slango::__private::{
    KernelInterface, RayTracingEntryPoint, RayTracingInterface, RayTracingStage,
};

use super::Plan;
use crate::error::Result;
use crate::names::{Scope, snake_case, upper_camel_case};

/// The method of `Shader` that a kernel of the same Rust name replaces.
const PIPELINE_WITH: &str = "ray_tracing_pipeline_with";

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

/// Returns `statement` for a module with an entry point of `stage`, or
/// nothing for a module without one, whose enumeration has no value that the
/// statement could pass on.
fn if_present(
    entry_points: &[RayTracingEntryPoint],
    stage: RayTracingStage,
    statement: TokenStream,
) -> Option<TokenStream> {
    entry_points
        .iter()
        .any(|entry_point| entry_point.stage == stage)
        .then_some(statement)
}

/// Returns the items for the ray tracing pipelines of a module with a ray
/// generation entry point, all inside the helper macro of the backend rhi,
/// because the backend wgpu has no ray tracing pipelines. Their names are
/// taken in `types`, and that of the method of `Shader` in `shader_items`.
///
/// Every such module gets the same types with the same fields, whichever
/// stages it has, so that the first entry point of a stage changes no
/// existing item.
pub(super) fn items(
    ray_tracing: &RayTracingInterface,
    kernels: &[KernelInterface],
    plan: &Plan,
    omitted: Option<&TokenStream>,
    types: &mut Scope,
    shader_items: &mut Scope,
) -> Result<TokenStream> {
    let entry_points = &ray_tracing.entry_points;
    let mut enumerations = Vec::with_capacity(STAGES.len());
    for stage in STAGES {
        let (name, words) = names(stage);
        let of_stage: Vec<&RayTracingEntryPoint> = entry_points
            .iter()
            .filter(|entry_point| entry_point.stage == stage)
            .collect();
        let owner = format!("the enumeration `{name}` of the {words} entry points");
        let type_name = types.take(name.to_owned(), owner)?;
        enumerations.push(enumeration(&type_name, words, &of_stage)?);
    }
    let mut take = |name: &str| {
        types.take(
            name.to_owned(),
            format!("the struct `{name}` of the ray tracing pipelines"),
        )
    };
    take("ShaderHitGroup")?;
    take("RayTracingPipelineOptions")?;
    let args_name = take("RayTracingArgs")?;
    take("ShaderRayTracingPipeline")?;
    shader_items.take(
        "ray_tracing_pipeline".to_owned(),
        "the method `ray_tracing_pipeline` of `Shader`".to_owned(),
    )?;

    let hit_group = hit_group();
    let options = options();
    let pipeline = pipeline(&args_name, plan, omitted);
    let methods = pipeline_methods(entry_points, kernels);
    Ok(quote! {
        ::slango::__private::rhi_only! {
            #(#enumerations)*

            #hit_group

            #options

            #pipeline

            #methods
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
    let doc = if entry_points.is_empty() {
        format!(" The {words} entry points of the module, which has none, so no value exists.")
    } else {
        format!(" The {words} entry points of the module.")
    };
    let arms = if entry_points.is_empty() {
        quote!(match self {})
    } else {
        quote!(match self { #(#names)* })
    };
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
                #arms
            }
        }
    })
}

/// Returns the struct `ShaderHitGroup`.
fn hit_group() -> TokenStream {
    let closest_hit = type_of(RayTracingStage::ClosestHit);
    let any_hit = type_of(RayTracingStage::AnyHit);
    let intersection = type_of(RayTracingStage::Intersection);
    quote! {
        /// A hit group of a ray tracing pipeline.
        ///
        /// A group names at least one entry point. A group for triangles
        /// names a closest-hit entry point, an any-hit entry point, or
        /// both, and a group for axis-aligned boxes also names an
        /// intersection entry point.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct ShaderHitGroup<'a> {
            /// The name of the group, which differs from the name of
            /// every other group and of every entry point of the
            /// pipeline.
            pub name: &'a str,
            /// The entry point that runs for the closest hit of a ray.
            pub closest_hit: ::core::option::Option<#closest_hit>,
            /// The entry point that runs for each possible hit of a ray
            /// and can reject it.
            pub any_hit: ::core::option::Option<#any_hit>,
            /// The entry point that finds the hits of a ray with a box.
            pub intersection: ::core::option::Option<#intersection>,
        }

        impl<'a> ShaderHitGroup<'a> {
            /// Returns a hit group named `name` that names no entry point
            /// yet.
            #[must_use]
            pub const fn new(name: &'a str) -> Self {
                Self {
                    name,
                    closest_hit: ::core::option::Option::None,
                    any_hit: ::core::option::Option::None,
                    intersection: ::core::option::Option::None,
                }
            }

            /// Sets the entry point that runs for the closest hit of a ray.
            #[must_use]
            pub const fn with_closest_hit(mut self, entry_point: #closest_hit) -> Self {
                self.closest_hit = ::core::option::Option::Some(entry_point);
                self
            }

            /// Sets the entry point that runs for each possible hit of a ray
            /// and can reject it.
            #[must_use]
            pub const fn with_any_hit(mut self, entry_point: #any_hit) -> Self {
                self.any_hit = ::core::option::Option::Some(entry_point);
                self
            }

            /// Sets the entry point that finds the hits of a ray with a box.
            #[must_use]
            pub const fn with_intersection(mut self, entry_point: #intersection) -> Self {
                self.intersection = ::core::option::Option::Some(entry_point);
                self
            }
        }
    }
}

/// Returns the struct `RayTracingPipelineOptions`, whose documentation states
/// what neither the types nor `slango` check.
///
/// Each size has a setter of its own, because two sizes that follow each
/// other in one call could be swapped without an error.
fn options() -> TokenStream {
    let ray_generation = type_of(RayTracingStage::RayGeneration);
    let miss = type_of(RayTracingStage::Miss);
    let callable = type_of(RayTracingStage::Callable);
    quote! {
        /// The entry points, hit groups, and limits of a ray tracing
        /// pipeline.
        ///
        /// Both sizes are required and have no default. The creation of a
        /// pipeline fails without
        /// [`with_max_payload_size`](Self::with_max_payload_size) or
        /// [`with_max_attribute_size`](Self::with_max_attribute_size).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct RayTracingPipelineOptions<'a> {
            /// The ray generation entry points, at least one.
            pub ray_generation: &'a [#ray_generation],
            /// The miss entry points. The position of an entry point, from
            /// 0, is the index that `TraceRay` takes as `MissShaderIndex`.
            pub miss: &'a [#miss],
            /// The callable entry points. The position of an entry point,
            /// from 0, is the index that `CallShader` takes.
            pub callable: &'a [#callable],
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
            pub hit_groups: &'a [ShaderHitGroup<'a>],
            /// The size in bytes of the largest ray payload, at least 4 and
            /// a multiple of 4, which is required.
            ///
            /// Slang reports no size that could check it, and a value that
            /// is too small is not valid use of the graphics API and can
            /// pass without an error. On Direct3D 12, a payload structure
            /// carries `[raypayload]` and an access qualifier on each field.
            /// On CUDA, a payload structure of some sizes needs padding, as
            /// [`RayTracingPipelineBuilder::max_payload_size`](::slango::RayTracingPipelineBuilder::max_payload_size)
            /// describes.
            pub max_payload_size: ::core::option::Option<u32>,
            /// The size in bytes of the largest hit attributes, from 4 to 32
            /// and a multiple of 4, which is required.
            ///
            /// The barycentric coordinates of a triangle take 8 bytes. A
            /// value that is too small is not detected.
            pub max_attribute_size: ::core::option::Option<u32>,
            /// The depth of `TraceRay` calls, 1 by default.
            ///
            /// With 1, only the ray generation entry point traces rays, and
            /// with 2, an entry point that such a ray runs can trace one
            /// more. The value is not checked against the device. Every
            /// Vulkan device allows at least 1, and Direct3D 12 allows 31.
            pub max_recursion: u32,
        }

        impl<'a> RayTracingPipelineOptions<'a> {
            /// Returns the options of a pipeline with the given ray
            /// generation entry points, at least one, no other entry point,
            /// and a recursion of 1. The pipeline also needs both sizes.
            #[must_use]
            pub const fn new(ray_generation: &'a [#ray_generation]) -> Self {
                Self {
                    ray_generation,
                    miss: &[],
                    callable: &[],
                    hit_groups: &[],
                    max_payload_size: ::core::option::Option::None,
                    max_attribute_size: ::core::option::Option::None,
                    max_recursion: 1,
                }
            }

            /// Sets the miss entry points, in the order of
            /// [`miss`](Self::miss).
            #[must_use]
            pub const fn with_miss(mut self, entry_points: &'a [#miss]) -> Self {
                self.miss = entry_points;
                self
            }

            /// Sets the callable entry points, in the order of
            /// [`callable`](Self::callable).
            #[must_use]
            pub const fn with_callable(mut self, entry_points: &'a [#callable]) -> Self {
                self.callable = entry_points;
                self
            }

            /// Sets the hit groups, in the order of
            /// [`hit_groups`](Self::hit_groups).
            #[must_use]
            pub const fn with_hit_groups(mut self, hit_groups: &'a [ShaderHitGroup<'a>]) -> Self {
                self.hit_groups = hit_groups;
                self
            }

            /// Sets the size in bytes of the largest ray payload, which
            /// [`max_payload_size`](Self::max_payload_size) describes.
            #[must_use]
            pub const fn with_max_payload_size(mut self, bytes: u32) -> Self {
                self.max_payload_size = ::core::option::Option::Some(bytes);
                self
            }

            /// Sets the size in bytes of the largest hit attributes, which
            /// [`max_attribute_size`](Self::max_attribute_size) describes.
            #[must_use]
            pub const fn with_max_attribute_size(mut self, bytes: u32) -> Self {
                self.max_attribute_size = ::core::option::Option::Some(bytes);
                self
            }

            /// Sets the depth of `TraceRay` calls, which
            /// [`max_recursion`](Self::max_recursion) describes.
            #[must_use]
            pub const fn with_max_recursion(mut self, depth: u32) -> Self {
                self.max_recursion = depth;
                self
            }
        }
    }
}

/// Returns the arguments struct of a trace and the struct
/// `ShaderRayTracingPipeline`, with `omitted` in the documentation of the
/// arguments.
fn pipeline(args_name: &Ident, plan: &Plan, omitted: Option<&TokenStream>) -> TokenStream {
    let declarations = plan.declarations();
    let lifetime = plan.lifetime();
    let elided = plan.elided();
    let use_args = plan.use_args(args_name);
    let calls = &plan.calls;
    let ray_generation = type_of(RayTracingStage::RayGeneration);
    quote! {
        /// The arguments of a trace, one field for each global parameter of
        /// the module.
        #omitted
        #[derive(Clone, Copy, Debug)]
        pub struct #args_name #lifetime {
            #declarations
        }

        /// A ray tracing pipeline of the module, created by
        /// [`Shader::ray_tracing_pipeline`].
        #[derive(Clone, Debug)]
        pub struct ShaderRayTracingPipeline {
            pipeline: ::slango::RayTracingPipeline,
        }

        impl ShaderRayTracingPipeline {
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

            /// Adds a trace of `size[0]` by `size[1]` by `size[2]` rays from a
            /// ray generation entry point of the pipeline to `batch`.
            ///
            /// A [`slango::Batch`] holds commands that the GPU runs in one
            /// submission, in the order in which they were added. The rays run
            /// once the batch is submitted.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Trace::record`] gives, such as a batch of another
            /// device.
            pub fn record(
                &self,
                batch: &mut ::slango::Batch,
                ray_generation: #ray_generation,
                args: &#args_name #elided,
                size: [u32; 3],
            ) -> ::slango::Result<()> {
                #use_args
                self.pipeline.trace(ray_generation.name()) #(#calls)* .record(batch, size)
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

/// Returns the statements that pass each field of a
/// `RayTracingPipelineOptions` but the recursion to `builder`, a new builder
/// of `slango`.
///
/// The methods of the builder name a missing size, so an absent size is left
/// to `slango` to report.
fn filled_builder(entry_points: &[RayTracingEntryPoint]) -> TokenStream {
    let statement = |stage, statement| if_present(entry_points, stage, statement);
    let miss = statement(
        RayTracingStage::Miss,
        quote! {
            for entry in options.miss {
                builder = builder.miss(entry.name());
            }
        },
    );
    let callable = statement(
        RayTracingStage::Callable,
        quote! {
            for entry in options.callable {
                builder = builder.callable(entry.name());
            }
        },
    );
    let closest_hit = statement(
        RayTracingStage::ClosestHit,
        quote! {
            if let ::core::option::Option::Some(entry) = group.closest_hit {
                hit_group = hit_group.with_closest_hit(entry.name());
            }
        },
    );
    let any_hit = statement(
        RayTracingStage::AnyHit,
        quote! {
            if let ::core::option::Option::Some(entry) = group.any_hit {
                hit_group = hit_group.with_any_hit(entry.name());
            }
        },
    );
    let intersection = statement(
        RayTracingStage::Intersection,
        quote! {
            if let ::core::option::Option::Some(entry) = group.intersection {
                hit_group = hit_group.with_intersection(entry.name());
            }
        },
    );
    let named = quote!(#closest_hit #any_hit #intersection);
    let mutable = (!named.is_empty()).then(|| quote!(mut));
    quote! {
        let mut builder = ::slango::RayTracingPipeline::builder(&self.module);
        for entry in options.ray_generation {
            builder = builder.ray_generation(entry.name());
        }
        #miss
        #callable
        for group in options.hit_groups {
            let #mutable hit_group = ::slango::HitGroup::new(group.name);
            #named
            builder = builder.hit_group(hit_group);
        }
        if let ::core::option::Option::Some(bytes) = options.max_payload_size {
            builder = builder.max_payload_size(bytes);
        }
        if let ::core::option::Option::Some(bytes) = options.max_attribute_size {
            builder = builder.max_attribute_size(bytes);
        }
    }
}

/// Returns the methods of `Shader` that create a pipeline from a
/// `RayTracingPipelineOptions`, one of them with a closure that changes the
/// builder of `slango` before the pipeline is created.
///
/// A kernel with the Rust name of the method with the closure keeps the name,
/// and the module then gets only the other method.
fn pipeline_methods(
    entry_points: &[RayTracingEntryPoint],
    kernels: &[KernelInterface],
) -> TokenStream {
    let builder = filled_builder(entry_points);
    let created = quote! {
        let pipeline = builder.build()?;
        ::core::result::Result::Ok(ShaderRayTracingPipeline { pipeline })
    };
    let is_replaced = kernels
        .iter()
        .any(|kernel| snake_case(&kernel.name) == PIPELINE_WITH);
    let (pipeline_body, pipeline_with) = if is_replaced {
        let body = quote! {
            #builder
            let builder = builder.max_recursion(options.max_recursion);
            #created
        };
        (body, None)
    } else {
        let method = quote! {
            /// Creates a ray tracing pipeline and its shader table, as
            /// [`ray_tracing_pipeline`](Self::ray_tracing_pipeline) does, after
            /// `configure` changed the builder of the pipeline.
            ///
            /// `configure` takes the builder with every field of `options` and
            /// returns it with further settings of `slango` that the options do
            /// not have, such as
            /// [`flags`](::slango::RayTracingPipelineBuilder::flags) and
            /// [`built_in_intersection`](::slango::RayTracingPipelineBuilder::built_in_intersection).
            ///
            /// # Errors
            ///
            /// Returns the errors of
            /// [`ray_tracing_pipeline`](Self::ray_tracing_pipeline).
            pub fn ray_tracing_pipeline_with(
                &self,
                options: &RayTracingPipelineOptions<'_>,
                configure: impl FnOnce(
                    ::slango::RayTracingPipelineBuilder<'_>,
                ) -> ::slango::RayTracingPipelineBuilder<'_>,
            ) -> ::slango::Result<ShaderRayTracingPipeline> {
                #builder
                let builder = configure(builder.max_recursion(options.max_recursion));
                #created
            }
        };
        let body = quote!(self.ray_tracing_pipeline_with(options, |builder| builder));
        (body, Some(method))
    };
    quote! {
        impl Shader {
            /// Creates a ray tracing pipeline and its shader table.
            ///
            /// # Errors
            ///
            /// Returns the errors of
            /// [`RayTracingPipelineBuilder::build`](::slango::RayTracingPipelineBuilder::build),
            /// such as one of the kind
            /// [`InvalidArgument`](::slango::ErrorKind::InvalidArgument) when
            /// the options lack a size, or one of the kind
            /// [`Unsupported`](::slango::ErrorKind::Unsupported) when the
            /// device offers no ray tracing pipelines.
            pub fn ray_tracing_pipeline(
                &self,
                options: &RayTracingPipelineOptions<'_>,
            ) -> ::slango::Result<ShaderRayTracingPipeline> {
                #pipeline_body
            }

            #pipeline_with
        }
    }
}

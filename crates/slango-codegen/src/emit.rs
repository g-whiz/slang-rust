use proc_macro2::{Ident, Literal, TokenStream};
use quote::{format_ident, quote};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::slice;

use slango::__private::{
    Access, Interface, KernelInterface, LoadedModule, Parameter, ParameterKind, Pointee,
    Precompiled, RayTracingInterface, RayTracingStage, UniformStructure, slang_type,
};

use crate::error::{Error, ErrorKind, Result};
use crate::names::{Scope, ident, snake_case, upper_camel_case};
use handles::{element_type, handle_type};
use types::{GENERATE, Inputs, Owner, struct_type, unsupported, value_type};

mod handles;
#[cfg(test)]
mod pretty;
mod ray_tracing;
mod structs;
mod types;

/// The items of `Shader` whose names no method of a kernel may take.
const SHADER_ITEMS: [&str; 2] = ["load", "module"];

/// The method of `Shader` that loads its modules into a link session, which a
/// kernel of the same Rust name replaces.
const LINK_MODULES: &str = "link_modules";

/// The method of `Shader` that takes the result of a link, which a kernel of
/// the same Rust name replaces.
const FROM_MODULE: &str = "from_module";

/// The names that a later version is likely to give an item of `Shader`,
/// which are taken already so that the item breaks no shader then.
const RESERVED_SHADER_ITEMS: [&str; 3] = ["device", "new", "render_pipeline"];

/// The names that a later version is likely to give a type, which are taken
/// already so that the type breaks no shader then.
const RESERVED_TYPES: [&str; 2] = ["RenderPipelineOptions", "ShaderRenderPipeline"];

/// Returns the tokens of the bindings of a precompiled module.
pub(crate) fn bindings(precompiled: &Precompiled) -> Result<TokenStream> {
    let Precompiled { interface, encoded } = precompiled;
    let Interface {
        kernels,
        dependencies,
        modules,
        ray_tracing,
        pointees,
    } = interface;
    let tracking = dependencies
        .iter()
        .map(|path| {
            let path = utf8(path)?;
            Ok(quote! { const _: &str = ::core::include_str!(#path); })
        })
        .collect::<Result<Vec<_>>>()?;
    let ray_tracing = ray_tracing
        .entry_points
        .iter()
        .any(|entry_point| entry_point.stage == RayTracingStage::RayGeneration)
        .then_some(ray_tracing);
    let declared: Vec<Inputs<'_>> = kernels
        .iter()
        .map(|kernel| Inputs::declared_by_kernel(kernel, pointees))
        .chain(ray_tracing.map(|items| Inputs::declared_by_ray_tracing(items, pointees)))
        .collect();
    let declared = structs::Declared::collect(&declared, pointees);
    let Planned {
        kernels: planned,
        ray_tracing,
        refusals,
    } = Planned::new(kernels, ray_tracing, pointees)?;
    let embedded = embedded(encoded, modules, &refusals)?;
    let inputs: Vec<Inputs<'_>> = planned
        .iter()
        .map(|(_, inputs, _)| inputs)
        .chain(ray_tracing.iter().map(|(_, inputs, _)| inputs))
        .cloned()
        .collect();
    let structures = structs::Structures::collect(&inputs, pointees)?;
    let mut types = Scope::reserving(&["Shader"], "the struct `Shader`");
    types.reserve(&RESERVED_TYPES, "a type reserved for a later version");
    let mut shader_items = Scope::reserving(&SHADER_ITEMS, "an item of `Shader`");
    shader_items.reserve(
        &RESERVED_SHADER_ITEMS,
        "an item of `Shader` reserved for a later version",
    );
    let ray_tracing = ray_tracing
        .map(|(items, inputs, plan)| {
            let omitted = omitted_handles(&inputs, "the code of the ray tracing entry points");
            ray_tracing::items(
                items,
                kernels,
                &plan,
                omitted.as_ref(),
                &mut types,
                &mut shader_items,
            )
        })
        .transpose()?;
    let ray_tracing_doc = ray_tracing.as_ref().map(|_| {
        quote! {
            ///
            /// The items for its ray tracing pipelines, such as
            /// `ray_tracing_pipeline` and `RayTracingPipelineOptions`, exist only when
            /// `slango` is built with its feature `rhi`.
        }
    });
    let Kernels { items, methods } = Kernels::generate(planned, &mut types, &mut shader_items)?;
    let structure_items = structures.items(&declared, &mut types)?;
    let link_methods = link_methods(kernels);

    Ok(quote! {
        #(#tracking)*

        #embedded

        #structure_items

        #(#items)*

        #ray_tracing

        /// The Slang module of the bindings, compiled when the crate was
        /// built, with a typed kernel for each of its compute entry points.
        ///
        /// A kernel is a function of the module that runs on many threads of
        /// the GPU at once. [`Shader::load`] creates the module on a device,
        /// a method returns each kernel, and a kernel runs with typed
        /// arguments.
        #(#methods)*
        #ray_tracing_doc
        #[derive(Clone, Debug)]
        pub struct Shader {
            module: ::slango::Module,
        }

        impl Shader {
            /// Loads the module on `device`.
            ///
            /// With the feature `wgpu` of `slango`, the load creates the code
            /// that was compiled when the crate was built, with no call into
            /// Slang. With the feature `rhi`, it compiles the Slang source of
            /// the module and of the modules that it imports, embedded when
            /// the crate was built, for the device.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] when `slango` cannot load the
            /// module on the device, for the reasons that
            /// [`slango::Device::load_module`] gives, or when the version of
            /// `slango` differs from the one that generated the bindings.
            pub fn load(device: &::slango::Device) -> ::slango::Result<Self> {
                let module = ::slango::__private::load_embedded(device, &Self::EMBEDDED)?;
                ::core::result::Result::Ok(Self { module })
            }

            /// Returns the module, for what the typed kernels do not offer,
            /// such as its render pipelines.
            #[must_use]
            pub fn module(&self) -> &::slango::Module {
                &self.module
            }
        }

        #link_methods
    })
}

/// Returns the methods of `Shader` for a link with the modules of a user.
///
/// A kernel with the Rust name of one of them keeps the name, and the module
/// then gets only the other one.
fn link_methods(kernels: &[KernelInterface]) -> Option<TokenStream> {
    let is_replaced = |method: &str| {
        kernels
            .iter()
            .any(|kernel| snake_case(&kernel.name) == method)
    };
    let has_link_modules = !is_replaced(LINK_MODULES);
    let has_from_module = !is_replaced(FROM_MODULE);
    let link_modules = has_link_modules.then(|| {
        let pass_on = if has_from_module {
            quote! {
                /// Link them with the modules of a user, and pass the result to
                /// [`Shader::from_module`].
            }
        } else {
            quote! {
                /// Link them with the modules of a user.
            }
        };
        quote! {
            /// Loads the Slang modules of the bindings into `session`: each
            /// module that the Slang file imports, and the module of the
            /// file as the last.
            ///
            #pass_on
            ///
            /// This method exists only when `slango` is built with its feature
            /// `rhi`.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::LinkSession::load_from_source`] gives.
            pub fn link_modules(
                session: &::slango::LinkSession,
            ) -> ::slango::Result<::std::vec::Vec<::slango::LinkModule>> {
                Self::EMBEDDED.link_modules(session)
            }
        }
    });
    let from_module = has_from_module.then(|| {
        let listed = if has_link_modules {
            quote! {
                /// Returns the bindings of `module`, the result of a link that
                /// lists the modules of [`Shader::link_modules`].
            }
        } else {
            quote! {
                /// Returns the bindings of `module`, the result of a link that
                /// lists the module of the Slang file.
            }
        };
        quote! {
            #listed
            ///
            /// The method of a kernel that `module` does not have fails.
            ///
            /// This method exists only when `slango` is built with its feature
            /// `rhi`.
            #[must_use]
            pub fn from_module(module: ::slango::Module) -> Self {
                Self { module }
            }
        }
    });
    (has_link_modules || has_from_module).then(|| {
        quote! {
            ::slango::__private::rhi_only! {
                impl Shader {
                    #link_modules

                    #from_module
                }
            }
        }
    })
}

/// Returns the private constant `EMBEDDED` of `Shader` for each backend, which
/// holds what `Shader::load` gives `slango` on that backend, and the errors
/// that only the backend rhi reports, among them `refusals`.
fn embedded(encoded: &[u8], modules: &[LoadedModule], refusals: &[String]) -> Result<TokenStream> {
    let version = Literal::u32_unsuffixed(slango::__private::ENCODING_VERSION);
    let encoded = Literal::byte_string(encoded);
    let modules = in_import_order(modules)?;
    let include_errors = included_files(&modules).into_iter().map(|(module, file)| {
        let message = format!(
            "the Slang file `{}` includes the file `{}` with `#include` or `__include`, but the bindings embed only modules when slango has the feature `rhi`, so make the included file a module and `import` it",
            module.path.display(),
            file.display()
        );
        quote!(::core::compile_error!(#message);)
    });
    let sources = modules
        .iter()
        .map(|module| {
            let name = &module.name;
            let path = utf8(&module.path)?;
            Ok(quote! {
                ::slango::__private::EmbeddedSource {
                    name: #name,
                    path: #path,
                    text: ::core::include_str!(#path),
                }
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(quote! {
        ::slango::__private::wgpu_only! {
            const _: () = ::core::assert!(
                ::slango::__private::ENCODING_VERSION == #version,
                "the bindings were generated for another version of slango, so the versions of slango and slango-macros differ"
            );

            impl Shader {
                /// The module of the bindings for slango with the feature
                /// `wgpu`: its layout snapshot with its SPIR-V, encoded when
                /// the crate was built.
                const EMBEDDED: ::slango::__private::Embedded<'static> =
                    ::slango::__private::Embedded { encoded: #encoded };
            }
        }

        ::slango::__private::rhi_only! {
            #(#include_errors)*
            #(::core::compile_error!(#refusals);)*

            impl Shader {
                /// The module of the bindings for slango with the feature
                /// `rhi`: the Slang source of the module and of each module
                /// that it imports, each after the modules that it imports,
                /// which a load compiles for the device.
                const EMBEDDED: ::slango::__private::Embedded<'static> =
                    ::slango::__private::Embedded {
                        sources: &[#(#sources),*],
                    };
            }
        }
    })
}

/// The arguments of the items that a module gets.
struct Planned<'a> {
    kernels: Vec<PlannedKernel<'a>>,
    ray_tracing: Option<(&'a RayTracingInterface, Inputs<'a>, Plan)>,
    /// The errors of the items that only the backend rhi has and that are left
    /// out because the generator does not support what they take.
    refusals: Vec<String>,
}

impl<'a> Planned<'a> {
    fn new(
        kernels: &'a [KernelInterface],
        ray_tracing: Option<&'a RayTracingInterface>,
        pointees: &'a [Pointee],
    ) -> Result<Self> {
        let mut refusals = Vec::new();
        let mut plan = |inputs: &Inputs<'a>, is_rhi_only: bool| {
            let structures = structs::Structures::collect(slice::from_ref(inputs), pointees);
            match structures.and_then(|_| plan_arguments(inputs)) {
                Err(error) if is_rhi_only && error.kind() == ErrorKind::Unsupported => {
                    refusals.push(error.to_string());
                    Ok(None)
                }
                planned => planned.map(Some),
            }
        };
        let mut planned = Vec::with_capacity(kernels.len());
        for kernel in kernels {
            let inputs = Inputs::of_kernel(kernel, pointees);
            let is_rhi_only = rhi_only_reason(kernel, &inputs).is_some();
            if let Some(plan) = plan(&inputs, is_rhi_only)? {
                planned.push((kernel, inputs, plan));
            }
        }
        let ray_tracing = match ray_tracing {
            Some(items) => {
                let inputs = Inputs::of_ray_tracing(items, pointees);
                plan(&inputs, true)?.map(|plan| (items, inputs, plan))
            }
            None => None,
        };
        Ok(Self {
            kernels: planned,
            ray_tracing,
            refusals,
        })
    }
}

/// A kernel with its inputs and the plan of its arguments.
type PlannedKernel<'a> = (&'a KernelInterface, Inputs<'a>, Plan);

/// The generated code of the kernels of a module.
struct Kernels {
    /// The items of each kernel.
    items: Vec<TokenStream>,
    /// The paragraphs of the documentation of `Shader` that name the method
    /// of each kernel.
    methods: Vec<TokenStream>,
}

impl Kernels {
    /// Generates the code of `kernels` and takes the names of their types in
    /// `types` and those of their methods in `shader_items`.
    fn generate(
        kernels: Vec<PlannedKernel<'_>>,
        types: &mut Scope,
        shader_items: &mut Scope,
    ) -> Result<Self> {
        let mut items = Vec::with_capacity(kernels.len());
        let mut methods = Vec::with_capacity(kernels.len());
        for (kernel, inputs, plan) in kernels {
            let slang_name = &kernel.name;
            let what = format!("the kernel `{slang_name}`");
            let name = upper_camel_case(slang_name);
            let type_name = types.take(name.clone(), what.clone())?;
            let args_name = types.take(
                format!("{name}Args"),
                format!("the arguments of the kernel `{slang_name}`"),
            )?;
            let method_name = shader_items.take(snake_case(slang_name), what)?;
            let KernelItems {
                items: kernel_items,
                indirect,
            } = kernel_items(kernel, &inputs, plan, &type_name, &args_name);
            let method = kernel_method(slang_name, &method_name, &type_name);
            let method_name = method_name.to_string();
            let doc = if let Some(reason) = rhi_only_reason(kernel, &inputs) {
                items.push(quote! {
                    ::slango::__private::rhi_only! { #kernel_items #indirect #method }
                });
                format!(
                    " The method `{method_name}` returns the kernel `{slang_name}`, which {reason}, so the method exists only with the feature `rhi` of `slango`."
                )
            } else {
                items.push(quote! {
                    #kernel_items
                    ::slango::__private::rhi_only! { #indirect }
                    #method
                });
                let target = method_name.strip_prefix("r#").unwrap_or(&method_name);
                format!(
                    " The method [`{method_name}`](Self::{target}) returns the kernel `{slang_name}`."
                )
            };
            methods.push(quote!(#[doc = ""] #[doc = #doc]));
        }
        Ok(Self { items, methods })
    }
}

/// Returns why the items of a kernel with `inputs` exist for the backend rhi
/// only, as a phrase that follows the kernel, or [`None`] when they exist for
/// both backends.
///
/// The backend wgpu runs no kernel that uses an acceleration structure and
/// creates no descriptor handle.
fn rhi_only_reason(kernel: &KernelInterface, inputs: &Inputs<'_>) -> Option<&'static str> {
    if uses_acceleration_structure(kernel) {
        Some("uses an acceleration structure")
    } else if inputs.takes_handles() {
        Some("takes descriptor handles")
    } else {
        None
    }
}

/// Returns whether the code of a kernel uses an acceleration structure.
fn uses_acceleration_structure(kernel: &KernelInterface) -> bool {
    kernel.parameters.iter().any(|parameter| {
        matches!(
            parameter.kind,
            ParameterKind::AccelerationStructure { used: true }
        )
    })
}

/// Returns the block with the method of `Shader` that returns a kernel.
///
/// Every kernel is a method that returns a `Result`, because a device can
/// reject a kernel while it runs the rest of the module, so that a change of
/// a parameter in the shader does not change how a program reaches a kernel.
fn kernel_method(slang_name: &str, method: &Ident, type_name: &Ident) -> TokenStream {
    let doc = format!(" Returns the kernel `{slang_name}`.");
    quote! {
        impl Shader {
            #[doc = #doc]
            ///
            /// The load of the module created the kernel, so the call only
            /// looks it up and returns a handle to it, which a program can
            /// keep.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Module::kernel`] gives, such as one of the kind
            /// [`Unsupported`](::slango::ErrorKind::Unsupported) when the
            /// device cannot run the kernel.
            pub fn #method(&self) -> ::slango::Result<#type_name> {
                ::core::result::Result::Ok(#type_name {
                    kernel: ::core::clone::Clone::clone(self.module.kernel(#slang_name)?),
                })
            }
        }
    }
}

/// A field of the arguments of a kernel or of a trace.
struct Argument {
    name: Ident,
    ty: TokenStream,
    doc: String,
    borrows: bool,
}

/// The fields of the arguments of a kernel or of a trace, and the calls that
/// give each parameter its value, in the order of the parameters. An
/// acceleration structure or a byte-address buffer that a kernel does not use
/// has neither, because no device needs it set and a program with the backend
/// wgpu cannot create what it takes. The resource table of code that uses the
/// bindless heap comes first in both.
struct Plan {
    arguments: Vec<Argument>,
    calls: Vec<TokenStream>,
}

impl Plan {
    /// Returns the fields of the arguments struct with their documentation.
    fn declarations(&self) -> TokenStream {
        let fields = self.arguments.iter().map(|argument| {
            let Argument { name, ty, doc, .. } = argument;
            quote! {
                #[doc = #doc]
                pub #name: #ty,
            }
        });
        quote!(#(#fields)*)
    }

    fn borrows(&self) -> bool {
        self.arguments.iter().any(|argument| argument.borrows)
    }

    /// Returns the lifetime parameter of the arguments struct, which it has
    /// only when it holds a reference.
    fn lifetime(&self) -> Option<TokenStream> {
        self.borrows().then(|| quote!(<'a>))
    }

    /// Returns the lifetime argument that a function names the arguments
    /// struct with.
    fn elided(&self) -> Option<TokenStream> {
        self.borrows().then(|| quote!(<'_>))
    }

    /// Returns a statement that reads `args`, for an arguments struct named
    /// `args_name` with no field that a call would read.
    fn use_args(&self, args_name: &Ident) -> Option<TokenStream> {
        self.arguments
            .is_empty()
            .then(|| quote!(let #args_name {} = args;))
    }
}

/// A structure among the plain values of one owner that no other structure
/// holds, with its field of the arguments once a parameter has reached it.
struct Outermost<'a> {
    structure: &'a UniformStructure,
    field: Option<Ident>,
}

impl Outermost<'_> {
    /// Returns the field of the structure, and adds it to `arguments` when
    /// the first parameter reaches the structure.
    fn field(
        &mut self,
        owner: Owner<'_>,
        scope: &mut Scope,
        arguments: &mut Vec<Argument>,
    ) -> Result<Ident> {
        if let Some(field) = &self.field {
            return Ok(field.clone());
        }
        let argument = structure_argument(owner, self.structure, scope)?;
        let field = argument.name.clone();
        arguments.push(argument);
        self.field = Some(field.clone());
        Ok(field)
    }
}

/// Returns the fields of the arguments of one owner and the calls that set
/// its parameters from them.
fn plan_arguments(inputs: &Inputs<'_>) -> Result<Plan> {
    let Inputs {
        owner,
        parameters,
        structures,
        uses_bindless,
        ..
    } = inputs;
    let owner = *owner;
    let mut outermost: Vec<Outermost<'_>> = structures
        .iter()
        .filter(|structure| {
            !structures
                .iter()
                .any(|outer| inside(&structure.path, &outer.path).is_some())
        })
        .map(|structure| Outermost {
            structure,
            field: None,
        })
        .collect();
    let mut scope = Scope::default();
    let mut arguments = Vec::with_capacity(parameters.len());
    let mut calls = Vec::with_capacity(parameters.len());
    if *uses_bindless {
        let argument = resources_argument(owner, &mut scope)?;
        let field = &argument.name;
        calls.push(quote!(.resources(args.#field)));
        arguments.push(argument);
    }
    for parameter in parameters {
        if has_no_argument(parameter) {
            continue;
        }
        let path = &parameter.path;
        let method = format_ident!("{}", call_method(&parameter.kind));
        let found = outermost
            .iter_mut()
            .find_map(|outer| inside(path, &outer.structure.path).map(|rest| (outer, rest)));
        if let Some((outer, rest)) = found {
            let field = outer.field(owner, &mut scope, &mut arguments)?;
            let what = parameter_description(owner, path);
            let access = rest
                .split('.')
                .map(|part| ident(&snake_case(part), &what))
                .collect::<Result<Vec<_>>>()?;
            calls.push(quote!(.#method(#path, args.#field #(.#access)*)));
        } else {
            let argument = argument(inputs, parameter, &mut scope)?;
            let field = &argument.name;
            calls.push(quote!(.#method(#path, args.#field)));
            arguments.push(argument);
        }
    }
    for outer in &outermost {
        if outer.field.is_none() {
            arguments.push(structure_argument(owner, outer.structure, &mut scope)?);
        }
    }
    Ok(Plan { arguments, calls })
}

/// Returns whether the arguments of a kernel hold no field for `parameter`,
/// which the kernel does not use.
fn has_no_argument(parameter: &Parameter) -> bool {
    matches!(
        parameter.kind,
        ParameterKind::AccelerationStructure { used: false }
            | ParameterKind::UnusedCooperativeMatrix
    )
}

/// Returns the field for the resource table, which code that uses the bindless
/// heap needs whatever its parameters are.
fn resources_argument(owner: Owner<'_>, scope: &mut Scope) -> Result<Argument> {
    Ok(Argument {
        name: scope.take(
            "resources".to_owned(),
            format!("the resource table of {owner}"),
        )?,
        ty: quote!(&'a ::slango::ResourceTable),
        doc: format!(
            " The resource table that issued the descriptor handles, the values through which {} reaches resources, and that keeps those resources alive.",
            owner.reader()
        ),
        borrows: true,
    })
}

/// Returns the paragraph of the documentation of the arguments struct that
/// names the descriptor handles without a field, when there are any.
fn omitted_handles(inputs: &Inputs<'_>, code: &str) -> Option<TokenStream> {
    inputs.omits_handles.then(|| {
        let doc = format!(
            " A descriptor handle, a value that names a resource, has no field, and neither has a buffer of handles that {code} does not use, because {code} reaches no resource through a handle."
        );
        quote!(#[doc = ""] #[doc = #doc])
    })
}

/// The items of one kernel, apart from its method of `Shader`.
struct KernelItems {
    /// The arguments struct and the kernel struct with the methods that both
    /// backends have.
    items: TokenStream,
    /// The block with the indirect methods of the kernel struct, which only
    /// the backend rhi has.
    indirect: TokenStream,
}

fn kernel_items(
    kernel: &KernelInterface,
    inputs: &Inputs<'_>,
    plan: Plan,
    type_name: &Ident,
    args_name: &Ident,
) -> KernelItems {
    let KernelInterface {
        name,
        thread_group_size,
        ..
    } = kernel;
    let omitted = omitted_handles(inputs, "the kernel");
    let unused = |parameter: &&Parameter| has_no_argument(parameter);
    let exception = inputs.parameters.iter().any(unused).then(|| {
        quote! {
            /// The one exception is an acceleration structure or a
            /// byte-address buffer that the kernel does not use, which has
            /// no field.
        }
    });
    let declarations = plan.declarations();
    let lifetime = plan.lifetime();
    let elided = plan.elided();
    let use_args = plan.use_args(args_name);
    let calls = plan.calls;
    let calls = quote!(#(#calls)*);
    let [x, y, z] = thread_group_size.map(Literal::u32_unsuffixed);
    let args_doc = format!(" The arguments of the kernel `{name}`, one field for each parameter.");
    let kernel_doc =
        format!(" The kernel `{name}` of the module, which [`{args_name}`] gives its arguments.");
    let indirect = quote! {
        impl #type_name {
            /// Adds a run of the kernel with `args` to `batch`, on as many
            /// thread groups as the element `index` of the buffer `indirect`
            /// gives when the command runs.
            ///
            /// A thread group is a set of [`Self::THREAD_GROUP_SIZE`] threads that
            /// run together.
            ///
            /// A [`slango::Batch`] holds commands that the GPU runs in one
            /// submission, in the order in which they were added. The kernel runs
            /// once the batch is submitted.
            ///
            /// The element holds the counts of thread groups along x, y, and
            /// z as three 32-bit integers, so that an earlier command of the
            /// batch can compute them. `slango` cannot check the counts, so
            /// `promise` states that this command keeps the contract of
            /// [`slango::IndirectPromise::new`].
            ///
            /// This method exists only when `slango` is built with its feature
            /// `rhi`.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Call::record_indirect`] gives, such as an element
            /// type that is not three 32-bit integers.
            pub fn record_indirect<T: ::slango::Element>(
                &self,
                batch: &mut ::slango::Batch,
                args: &#args_name #elided,
                indirect: &::slango::Buffer<T>,
                index: usize,
                promise: ::slango::IndirectPromise,
            ) -> ::slango::Result<()> {
                #use_args
                self.kernel.call() #calls .record_indirect(batch, indirect, index, promise)
            }

            /// Runs the kernel with `args` on as many thread groups as the
            /// element `index` of the buffer `indirect` gives when the kernel
            /// runs.
            ///
            /// A thread group is a set of [`Self::THREAD_GROUP_SIZE`] threads that
            /// run together.
            ///
            /// The element and `promise` are those of
            /// [`Self::record_indirect`].
            ///
            /// This method exists only when `slango` is built with its feature
            /// `rhi`.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Call::dispatch_indirect`] gives, such as an element
            /// type that is not three 32-bit integers.
            pub fn dispatch_indirect<T: ::slango::Element>(
                &self,
                args: &#args_name #elided,
                indirect: &::slango::Buffer<T>,
                index: usize,
                promise: ::slango::IndirectPromise,
            ) -> ::slango::Result<()> {
                #use_args
                self.kernel.call() #calls .dispatch_indirect(indirect, index, promise)
            }
        }
    };

    let items = quote! {
        #[doc = #args_doc]
        ///
        /// Each field holds the value or the resource that the call gives the
        /// parameter of the same name. A parameter that the compiled kernel
        /// does not use has a field too, so the fields do not change when the
        /// compiler drops a parameter.
        #exception
        #omitted
        #[derive(Clone, Copy, Debug)]
        pub struct #args_name #lifetime {
            #declarations
        }

        #[doc = #kernel_doc]
        ///
        /// A kernel is a function of the module that runs on many threads of
        /// the GPU at once, in groups of [`Self::THREAD_GROUP_SIZE`] threads.
        ///
        /// The methods `record_indirect` and `dispatch_indirect`, which read
        /// the number of thread groups from a buffer, exist only with the
        /// feature `rhi` of `slango`.
        #[derive(Clone, Debug)]
        pub struct #type_name {
            kernel: ::slango::Kernel,
        }

        impl #type_name {
            /// The number of threads in each thread group, a set of threads
            /// that run together on the GPU, along x, y, and z, which the
            /// `[numthreads]` attribute of the kernel sets.
            pub const THREAD_GROUP_SIZE: [u32; 3] = [#x, #y, #z];

            /// Runs the kernel with `args` on at least `elements` threads
            /// along x, y, and z, in as many thread groups as that needs.
            ///
            /// A thread group is a set of [`Self::THREAD_GROUP_SIZE`] threads that
            /// run together.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Call::dispatch`] gives, such as a buffer of another
            /// device.
            pub fn dispatch(&self, args: &#args_name #elided, elements: [u32; 3]) -> ::slango::Result<()> {
                #use_args
                self.kernel.call() #calls .dispatch(elements)
            }

            /// Runs the kernel with `args` on `groups` thread groups along x, y,
            /// and z.
            ///
            /// A thread group is a set of [`Self::THREAD_GROUP_SIZE`] threads that
            /// run together.
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Call::dispatch_groups`] gives, such as a buffer of
            /// another device.
            pub fn dispatch_groups(&self, args: &#args_name #elided, groups: [u32; 3]) -> ::slango::Result<()> {
                #use_args
                self.kernel.call() #calls .dispatch_groups(groups)
            }

            /// Adds a run of the kernel with `args` to `batch`, on at least
            /// `elements` threads along x, y, and z, in as many thread groups
            /// as that needs.
            ///
            /// A thread group is a set of [`Self::THREAD_GROUP_SIZE`] threads that
            /// run together.
            ///
            /// A [`slango::Batch`] holds commands that the GPU runs in one
            /// submission, in the order in which they were added. The kernel runs
            /// once the batch is submitted.
            ///
            /// Batches need the feature `rhi` of `slango`. With the feature `wgpu`,
            /// [`slango::Device::batch`] fails with
            /// [`slango::ErrorKind::Unsupported`].
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Call::record`] gives, such as a batch of another
            /// device.
            pub fn record(
                &self,
                batch: &mut ::slango::Batch,
                args: &#args_name #elided,
                elements: [u32; 3],
            ) -> ::slango::Result<()> {
                #use_args
                self.kernel.call() #calls .record(batch, elements)
            }

            /// Adds a run of the kernel with `args` to `batch`, on `groups`
            /// thread groups along x, y, and z.
            ///
            /// A thread group is a set of [`Self::THREAD_GROUP_SIZE`] threads that
            /// run together.
            ///
            /// A [`slango::Batch`] holds commands that the GPU runs in one
            /// submission, in the order in which they were added. The kernel runs
            /// once the batch is submitted.
            ///
            /// Batches need the feature `rhi` of `slango`. With the feature `wgpu`,
            /// [`slango::Device::batch`] fails with
            /// [`slango::ErrorKind::Unsupported`].
            ///
            /// # Errors
            ///
            /// Returns a [`slango::Error`] for the reasons that
            /// [`slango::Call::record_groups`] gives, such as a batch of
            /// another device.
            pub fn record_groups(
                &self,
                batch: &mut ::slango::Batch,
                args: &#args_name #elided,
                groups: [u32; 3],
            ) -> ::slango::Result<()> {
                #use_args
                self.kernel.call() #calls .record_groups(batch, groups)
            }

            /// Returns the kernel, for a call that sets its parameters by
            /// name.
            #[must_use]
            pub fn kernel(&self) -> &::slango::Kernel {
                &self.kernel
            }
        }
    };
    KernelItems { items, indirect }
}

fn argument(inputs: &Inputs<'_>, parameter: &Parameter, scope: &mut Scope) -> Result<Argument> {
    let Inputs {
        owner, pointees, ..
    } = *inputs;
    let reader = owner.reader();
    let Parameter { path, kind } = parameter;
    let refused = |refusal: handles::Refusal| {
        refusal.into_error(|text| unsupported(owner, path, &format!("it is {text}")))
    };
    let (ty, doc, borrows) = match kind {
        ParameterKind::Value(value) => (
            value_type(value),
            format!(" The value of the parameter `{path}`."),
            false,
        ),
        ParameterKind::Buffer {
            access, element, ..
        } => {
            let element = element_type(element, pointees).map_err(refused)?;
            let access = match access {
                Access::ReadOnly => "reads",
                Access::ReadWrite => "reads and writes",
            };
            (
                quote!(&'a ::slango::Buffer<#element>),
                format!(" The buffer bound to the parameter `{path}`, which {reader} {access}."),
                true,
            )
        }
        ParameterKind::Handle(handle) => (
            handle_type(handle, pointees).map_err(refused)?,
            format!(
                " The descriptor handle for the parameter `{path}`, through which {reader} reaches a resource of [`resources`](Self::resources)."
            ),
            false,
        ),
        ParameterKind::Texture {
            access,
            name,
            scalar,
        } => {
            let access = match access {
                Access::ReadOnly => "reads",
                Access::ReadWrite => "reads and writes",
            };
            let scalar = slang_type(*scalar, 1);
            (
                quote!(&'a ::slango::Texture),
                format!(
                    " The texture bound to the parameter `{path}`, a `{name}` with elements of `{scalar}`, which {reader} {access}."
                ),
                true,
            )
        }
        ParameterKind::Sampler { compares } => {
            let sampler = if *compares {
                "a `SamplerComparisonState`, which needs a sampler with a comparison"
            } else {
                "a `SamplerState`, which needs a sampler without a comparison"
            };
            (
                quote!(&'a ::slango::Sampler),
                format!(
                    " The sampler bound to the parameter `{path}`, which states how {reader} reads a texture. The parameter is {sampler}."
                ),
                true,
            )
        }
        ParameterKind::AccelerationStructure { .. } => (
            quote!(&'a ::slango::Tlas),
            format!(
                " The acceleration structure bound to the parameter `{path}`, through which {reader} traces rays."
            ),
            true,
        ),
        ParameterKind::UnusedCooperativeMatrix => {
            return Err(unsupported(
                owner,
                path,
                "it is a byte-address buffer, which no typed argument binds",
            ));
        }
    };
    Ok(Argument {
        name: argument_name(owner, path, scope)?,
        ty,
        doc,
        borrows,
    })
}

/// Returns the method of `slango::Call` and `slango::Trace` that gives a
/// parameter of `kind`.
fn call_method(kind: &ParameterKind) -> &'static str {
    match kind {
        ParameterKind::Value(_) => "set",
        ParameterKind::Buffer { .. } => "bind",
        ParameterKind::Handle(_) => "handle",
        ParameterKind::Texture { .. } => "texture",
        ParameterKind::Sampler { .. } => "sampler",
        ParameterKind::AccelerationStructure { .. } => "tlas",
        ParameterKind::UnusedCooperativeMatrix => "cooperative_vector_matrix",
    }
}

/// Returns the field of the arguments of one owner for a structure among its
/// plain values that no other structure holds.
fn structure_argument(
    owner: Owner<'_>,
    structure: &UniformStructure,
    scope: &mut Scope,
) -> Result<Argument> {
    let UniformStructure { path, name } = structure;
    Ok(Argument {
        name: argument_name(owner, path, scope)?,
        ty: struct_type(name)?,
        doc: format!(
            " The value of the parameter `{path}`, whose fields the call sets one by one."
        ),
        borrows: false,
    })
}

/// Returns the field of the arguments of one owner for the parameter at
/// `path`, named in `scope`.
fn argument_name(owner: Owner<'_>, path: &str, scope: &mut Scope) -> Result<Ident> {
    scope.take(snake_case(path), parameter_description(owner, path))
}

/// Returns the text that names the parameter at `path` in an error.
fn parameter_description(owner: Owner<'_>, path: &str) -> String {
    format!("the parameter `{path}` of {owner}")
}

/// Returns the path of a field inside the value at `outer` relative to
/// `outer`, or `None` when `path` is not inside it.
fn inside<'a>(path: &'a str, outer: &str) -> Option<&'a str> {
    path.strip_prefix(outer)?.strip_prefix('.')
}

/// Returns the text of a path of a file that Slang read, or an error when it
/// is not valid UTF-8, which the generated code cannot name.
fn utf8(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::new(ErrorKind::Unsupported, GENERATE).with_detail(format!(
            "the path `{}` of a file that Slang read is not valid UTF-8",
            path.display()
        ))
    })
}

/// Returns the modules that Slang loaded, each after every module that it
/// imports, which is every other module whose file Slang read for it, so the
/// module of the shader, which imports every other, comes last. It fails
/// when no module is given or when modules import each other.
fn in_import_order(modules: &[LoadedModule]) -> Result<Vec<&LoadedModule>> {
    let mut remaining: Vec<(&LoadedModule, PathBuf, HashSet<PathBuf>)> = modules
        .iter()
        .map(|module| {
            let files = module.files.iter().map(|file| identity(file)).collect();
            (module, identity(&module.path), files)
        })
        .collect();
    let mut ordered = Vec::with_capacity(modules.len());
    while !remaining.is_empty() {
        let ready = remaining.iter().position(|(module, _, files)| {
            !remaining
                .iter()
                .any(|(other, path, _)| other.name != module.name && files.contains(path))
        });
        let Some(ready) = ready else {
            let names: Vec<&str> = remaining
                .iter()
                .map(|(module, ..)| module.name.as_str())
                .collect();
            return Err(
                Error::new(ErrorKind::Compile, GENERATE).with_detail(format!(
                    "the modules `{}` import each other, so no order loads each after the modules that it imports",
                    names.join("`, `")
                )),
            );
        };
        ordered.push(remaining.remove(ready).0);
    }
    if ordered.is_empty() {
        return Err(Error::new(ErrorKind::Compile, GENERATE)
            .with_detail("Slang reports no module for the shader".to_owned()));
    }
    Ok(ordered)
}

/// Returns each file that a module includes, once, with the first of
/// `modules` that lists it.
///
/// Slang lists the files of a module together with those of the modules that
/// it imports, so the first module in import order is the one whose text
/// includes the file.
fn included_files<'a>(modules: &[&'a LoadedModule]) -> Vec<(&'a LoadedModule, &'a Path)> {
    let mut known: HashSet<PathBuf> = modules
        .iter()
        .map(|module| identity(&module.path))
        .collect();
    modules
        .iter()
        .flat_map(|&module| {
            module
                .files
                .iter()
                .map(move |file| (module, file.as_path()))
        })
        .filter(|(_, file)| known.insert(identity(file)))
        .collect()
}

/// Returns a path that is equal for two paths of one file, because Slang
/// names the file of a module by the path through which it found the module,
/// and the files that it read by their canonical paths.
///
/// A path that names no file stands for itself.
fn identity(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests;

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use slango::__private::{
    KernelInterface, Parameter, Pointee, RayTracingInterface, Scalar, Shape, UniformStructure,
    ValueType,
};
use std::fmt;

use super::handles::{holds_handle, unneeded_without_heap};
use super::inside;
use crate::error::{Error, ErrorKind, Result};
use crate::names::{ident, upper_camel_case};

pub(super) const GENERATE: &str = "generate the bindings";

/// What takes a parameter. Its `Display` text names the owner in an error.
#[derive(Clone, Copy, Debug)]
pub(super) enum Owner<'a> {
    /// The kernel of this name.
    Kernel(&'a str),
    /// The ray tracing entry points of the module, which share its global
    /// parameters.
    RayTracing,
}

impl Owner<'_> {
    /// Returns the words that stand for the owner in the documentation of
    /// an argument.
    pub(super) fn reader(self) -> &'static str {
        match self {
            Self::Kernel(_) => "the kernel",
            Self::RayTracing => "a ray tracing entry point",
        }
    }

    /// Returns the words that stand for what takes a value in the
    /// documentation of a generated struct.
    pub(super) fn taker(self) -> &'static str {
        match self {
            Self::Kernel(_) => "a kernel",
            Self::RayTracing => "a trace",
        }
    }
}

impl fmt::Display for Owner<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kernel(name) => write!(f, "the kernel `{name}`"),
            Self::RayTracing => f.write_str("the ray tracing entry points"),
        }
    }
}

/// The parameters of one owner that take an argument, the structures among
/// its plain values, and what its code uses.
///
/// Code that does not use the bindless heap, the descriptors that a shader
/// reaches through descriptor handles, gets no argument for a handle, because
/// a device without bindless resources can run it and offers no value for one.
/// A structure that holds a handle is then no argument either, and each other
/// field of it is an argument of its own.
#[derive(Clone, Debug)]
pub(super) struct Inputs<'a> {
    pub(super) owner: Owner<'a>,
    pub(super) parameters: Vec<&'a Parameter>,
    pub(super) structures: Vec<&'a UniformStructure>,
    pub(super) uses_bindless: bool,
    /// The elements of the buffers that the handles of the module name.
    pub(super) pointees: &'a [Pointee],
    /// Whether a descriptor handle, or a buffer of them, has no argument.
    pub(super) omits_handles: bool,
}

impl<'a> Inputs<'a> {
    pub(super) fn of_kernel(kernel: &'a KernelInterface, pointees: &'a [Pointee]) -> Self {
        Self::declared_by_kernel(kernel, pointees).without_unneeded()
    }

    pub(super) fn of_ray_tracing(
        ray_tracing: &'a RayTracingInterface,
        pointees: &'a [Pointee],
    ) -> Self {
        Self::declared_by_ray_tracing(ray_tracing, pointees).without_unneeded()
    }

    /// Returns the inputs of a kernel with every parameter and structure that
    /// it declares, also those that take no argument.
    pub(super) fn declared_by_kernel(kernel: &'a KernelInterface, pointees: &'a [Pointee]) -> Self {
        Self::new(
            Owner::Kernel(&kernel.name),
            &kernel.parameters,
            &kernel.structures,
            kernel.uses_bindless,
            pointees,
        )
    }

    /// Returns the inputs of the ray tracing entry points with every parameter
    /// and structure that they declare, also those that take no argument.
    pub(super) fn declared_by_ray_tracing(
        ray_tracing: &'a RayTracingInterface,
        pointees: &'a [Pointee],
    ) -> Self {
        Self::new(
            Owner::RayTracing,
            &ray_tracing.parameters,
            &ray_tracing.structures,
            ray_tracing
                .entry_points
                .iter()
                .any(|entry_point| entry_point.uses_bindless),
            pointees,
        )
    }

    fn new(
        owner: Owner<'a>,
        parameters: &'a [Parameter],
        structures: &'a [UniformStructure],
        uses_bindless: bool,
        pointees: &'a [Pointee],
    ) -> Self {
        Self {
            owner,
            parameters: parameters.iter().collect(),
            structures: structures.iter().collect(),
            uses_bindless,
            pointees,
            omits_handles: false,
        }
    }

    /// Returns the inputs without what takes no argument, because the code does
    /// not use the bindless heap.
    fn without_unneeded(mut self) -> Self {
        if self.uses_bindless {
            return self;
        }
        let (omitted, parameters): (Vec<_>, Vec<_>) = self
            .parameters
            .into_iter()
            .partition(|parameter| unneeded_without_heap(parameter));
        self.structures.retain(|structure| {
            !omitted
                .iter()
                .any(|parameter| inside(&parameter.path, &structure.path).is_some())
        });
        self.omits_handles = !omitted.is_empty();
        self.parameters = parameters;
        self
    }

    /// Returns whether an argument is a resource table or names a handle type
    /// of `slango`, which only the backend rhi can create.
    pub(super) fn takes_handles(&self) -> bool {
        self.uses_bindless
            || self
                .parameters
                .iter()
                .any(|parameter| holds_handle(parameter))
    }
}

pub(super) fn scalar_type(scalar: Scalar) -> TokenStream {
    match scalar {
        Scalar::Bool => quote!(bool),
        Scalar::Int32 => quote!(i32),
        Scalar::Uint32 => quote!(u32),
        Scalar::Float32 => quote!(f32),
    }
}

pub(super) fn value_type(value: &ValueType) -> TokenStream {
    shape_type(&scalar_type(value.scalar), &value.shape)
}

fn shape_type(scalar: &TokenStream, shape: &Shape) -> TokenStream {
    match shape {
        Shape::Scalar => scalar.clone(),
        Shape::Vector { length } => {
            let length = Literal::u32_unsuffixed(*length);
            quote!([#scalar; #length])
        }
        Shape::Matrix { rows, columns } => {
            let rows = Literal::u32_unsuffixed(*rows);
            let columns = Literal::u32_unsuffixed(*columns);
            quote!([[#scalar; #columns]; #rows])
        }
        Shape::Array {
            length, element, ..
        } => {
            let element = shape_type(scalar, element);
            let length = Literal::u64_unsuffixed(*length);
            quote!([#element; #length])
        }
    }
}

/// Returns the Rust type of the generated struct of the structure `name`.
pub(super) fn struct_type(name: &str) -> Result<TokenStream> {
    let ty = ident(&upper_camel_case(name), &format!("the structure `{name}`"))?;
    Ok(quote!(#ty))
}

/// Returns the error for a parameter that the generator does not
/// support, with the reason.
pub(super) fn unsupported(owner: Owner<'_>, path: &str, reason: &str) -> Error {
    Error::new(ErrorKind::Unsupported, GENERATE).with_detail(format!(
        "the parameter `{path}` of {owner} is not supported, because {reason}"
    ))
}

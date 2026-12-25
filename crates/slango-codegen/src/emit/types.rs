use proc_macro2::{Literal, TokenStream};
use quote::quote;
use slango::__private::{
    KernelInterface, Parameter, RayTracingInterface, Scalar, Shape, UniformStructure, ValueType,
};
use std::fmt;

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

/// The parameters of one owner and the structures among its plain values.
#[derive(Clone, Copy, Debug)]
pub(super) struct Inputs<'a> {
    pub(super) owner: Owner<'a>,
    pub(super) parameters: &'a [Parameter],
    pub(super) structures: &'a [UniformStructure],
}

impl<'a> Inputs<'a> {
    pub(super) fn of_kernel(kernel: &'a KernelInterface) -> Self {
        Self {
            owner: Owner::Kernel(&kernel.name),
            parameters: &kernel.parameters,
            structures: &kernel.structures,
        }
    }

    pub(super) fn of_ray_tracing(ray_tracing: &'a RayTracingInterface) -> Self {
        Self {
            owner: Owner::RayTracing,
            parameters: &ray_tracing.parameters,
            structures: &ray_tracing.structures,
        }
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

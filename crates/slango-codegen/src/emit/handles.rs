use proc_macro2::TokenStream;
use quote::quote;
use slango::__private::{
    Access, ElementType, FieldType, HandleType, Parameter, ParameterKind, Pointee, Scalar,
    Structure, pointee, slang_type,
};

use super::types::{scalar_type, struct_type};
use crate::error::Error;

/// Why a Slang type has no Rust type.
#[derive(Debug)]
pub(super) enum Refusal {
    /// No Rust type stands for it. The text names it and says why, to follow
    /// `it is ` or `the field is `.
    NoType(String),
    /// Its name gives no Rust name.
    Name(Error),
}

impl Refusal {
    /// Returns the error, which `unsupported` makes from the text when no
    /// Rust type stands for the Slang type.
    pub(super) fn into_error(self, unsupported: impl FnOnce(&str) -> Error) -> Error {
        match self {
            Self::NoType(text) => unsupported(&text),
            Self::Name(error) => error,
        }
    }

    /// Puts `outer`, which names what holds the refused type, before the text.
    fn inside(self, outer: &str) -> Self {
        match self {
            Self::NoType(text) => Self::NoType(format!("{outer} {text}")),
            Self::Name(error) => Self::Name(error),
        }
    }
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Self::Name(error)
    }
}

/// Returns the Rust type of the elements of a structured buffer, or why no
/// element type of `slango` and no generated struct matches them.
///
/// `pointees` holds the elements of the buffers that the handles of the module
/// name.
pub(super) fn element_type(
    element: &ElementType,
    pointees: &[Pointee],
) -> Result<TokenStream, Refusal> {
    let name = match element {
        ElementType::Plain { scalar, components } => {
            let rust = match scalar {
                Scalar::Int32 | Scalar::Uint32 | Scalar::Float32 => Some(scalar_type(*scalar)),
                Scalar::Bool => None,
            };
            match (rust, components) {
                (Some(rust), 1) => return Ok(rust),
                (Some(rust), 4) => return Ok(quote!([#rust; 4])),
                _ => &slang_type(*scalar, *components),
            }
        }
        ElementType::OtherPlain { name } => name,
        ElementType::Structure(structure) => return Ok(struct_type(&structure.name)?),
        ElementType::Handle(handle) => {
            return handle_type(handle, pointees)
                .map_err(|refusal| refusal.inside("a structured buffer of"));
        }
        ElementType::Composite => {
            return Err(Refusal::NoType(
                "a structured buffer of a matrix, an array, or another composite type, which has no built-in element type in slango"
                    .to_owned(),
            ));
        }
    };
    Err(Refusal::NoType(format!(
        "a structured buffer of `{name}`, which has no built-in element type in slango"
    )))
}

/// Returns the handle type of `slango` for a descriptor handle, or why it has
/// none.
pub(super) fn handle_type(
    handle: &HandleType,
    pointees: &[Pointee],
) -> Result<TokenStream, Refusal> {
    Ok(match handle {
        HandleType::Buffer {
            access,
            pointee: index,
        } => {
            let element = &pointee(pointees, *index).element;
            let element = element_type(element, pointees)
                .map_err(|refusal| refusal.inside("a descriptor handle of"))?;
            match access {
                Access::ReadOnly => quote!(::slango::BufferHandle<#element>),
                Access::ReadWrite => quote!(::slango::RwBufferHandle<#element>),
            }
        }
        HandleType::Texture => quote!(::slango::TextureHandle),
        HandleType::Sampler => quote!(::slango::SamplerHandle),
        HandleType::AccelerationStructure => quote!(::slango::TlasHandle),
        HandleType::Other { name } => {
            return Err(Refusal::NoType(format!(
                "the descriptor handle `{name}`, which has no handle type in slango"
            )));
        }
    })
}

/// Returns whether a descriptor handle is `parameter` or lies in the elements
/// of the structured buffer that it is, so that its argument names a handle
/// type of `slango`.
pub(super) fn holds_handle(parameter: &Parameter) -> bool {
    match &parameter.kind {
        ParameterKind::Handle(_) => true,
        ParameterKind::Buffer { element, .. } => match element {
            ElementType::Handle(_) => true,
            ElementType::Structure(structure) => structure_holds_handle(structure),
            ElementType::Plain { .. } | ElementType::OtherPlain { .. } | ElementType::Composite => {
                false
            }
        },
        ParameterKind::Value(_)
        | ParameterKind::Texture { .. }
        | ParameterKind::Sampler { .. }
        | ParameterKind::AccelerationStructure { .. }
        | ParameterKind::UnusedCooperativeMatrix => false,
    }
}

/// Returns whether code that does not use the bindless heap needs no value for
/// `parameter`, a descriptor handle or a buffer of them that it does not use.
pub(super) fn unneeded_without_heap(parameter: &Parameter) -> bool {
    match &parameter.kind {
        ParameterKind::Buffer { used, .. } => !used && holds_handle(parameter),
        _ => holds_handle(parameter),
    }
}

/// Returns whether a descriptor handle is a field of `structure` or lies in one.
pub(super) fn structure_holds_handle(structure: &Structure) -> bool {
    structure.fields.iter().any(|field| match &field.ty {
        FieldType::Handle(_) => true,
        FieldType::Structure(inner) => structure_holds_handle(inner),
        FieldType::Value(_) | FieldType::Other { .. } => false,
    })
}

#[cfg(test)]
mod tests;

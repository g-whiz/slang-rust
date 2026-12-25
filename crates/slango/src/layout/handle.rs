use slang_compiler::reflection::{
    LayoutSize, ResourceAccess, ResourceBaseShape, ScalarType, Type, TypeKind, TypeLayout, Variable,
};
use slang_compiler::{Metadata, ParameterCategory};

use super::{Access, ElementType, HandleType, Walk};
use crate::error::{Error, Result};

/// How many types that hold each other the walk follows before it takes the
/// innermost one for a type that holds a handle, because a generic type can
/// name an unlimited number of types.
const MAX_DEPTH: usize = 64;

/// Returns whether the code of the entry point of `metadata` reads the
/// bindless heap.
pub(super) fn uses_heap(metadata: &Metadata) -> bool {
    metadata.uses_bindless_resource_heap() == Some(true)
}

/// A `DescriptorHandle<T>`, with its `T` when Slang gives it.
struct Descriptor<'t> {
    resource: Option<Type<'t>>,
}

/// Returns `ty` as a `DescriptorHandle`, or `None` for any other type.
///
/// A structure of the shader with the same name and no fields also matches
/// when it is generic, which changes nothing, because it takes no bytes.
fn descriptor(ty: Type<'_>) -> Result<Option<Descriptor<'_>>> {
    if ty.kind().map_err(Error::compile)? != TypeKind::Struct
        || ty.name().map_err(Error::compile)? != Some("DescriptorHandle")
        || ty.fields().next().is_some()
    {
        return Ok(None);
    }
    let Some(generic) = ty.generic_container() else {
        return Ok(None);
    };
    let resource = match generic.type_parameters().next() {
        Some(parameter) => generic.concrete_type(parameter).map_err(Error::compile)?,
        None => None,
    };
    Ok(Some(Descriptor { resource }))
}

/// Returns whether a value of the type `ty` holds a handle in one of its
/// elements or fields, or is one, where `depth` types hold it.
fn holds_handle(ty: Type<'_>, depth: usize) -> Result<bool> {
    if depth > MAX_DEPTH || descriptor(ty)?.is_some() {
        return Ok(true);
    }
    let mut parts: Vec<Type<'_>> = match ty.kind().map_err(Error::compile)? {
        TypeKind::Struct => ty.fields().filter_map(Variable::ty).collect(),
        TypeKind::Array => ty.element_type().into_iter().collect(),
        _ => Vec::new(),
    };
    while let Some(part) = parts.pop() {
        if holds_handle(part, depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn other(ty: Type<'_>) -> Result<HandleType> {
    Ok(HandleType::Other {
        name: ty.full_name().map_err(Error::compile)?,
    })
}

impl Walk<'_> {
    /// Returns the handle that a value of the declared type `declared` at
    /// `path` is, or `None` when it is no handle and no array of handles.
    ///
    /// The layout of a handle is that of the numbers that represent it, so
    /// only the declared type of a value tells the two apart.
    pub(super) fn handle(
        &self,
        declared: Option<Type<'_>>,
        path: &str,
    ) -> Result<Option<HandleType>> {
        let Some(declared) = declared else {
            return Ok(None);
        };
        if let Some(descriptor) = descriptor(declared)? {
            self.declares_handle.set(true);
            return match descriptor.resource {
                Some(resource) => self.handle_of(declared, resource, path).map(Some),
                None => other(declared).map(Some),
            };
        }
        let mut element = declared;
        while element.kind().map_err(Error::compile)? == TypeKind::Array {
            let Some(inner) = element.element_type() else {
                return Ok(None);
            };
            element = inner;
        }
        if descriptor(element)?.is_none() {
            return Ok(None);
        }
        self.declares_handle.set(true);
        other(declared).map(Some)
    }

    /// Returns the handle that an element or a field of the declared type
    /// `declared` in a structured buffer is, as [`Walk::handle`] does, and
    /// also one of another type for an array of structures that hold a
    /// handle, because no Rust type matches either.
    pub(super) fn element_handle(
        &self,
        declared: Option<Type<'_>>,
        path: &str,
    ) -> Result<Option<HandleType>> {
        if let Some(handle) = self.handle(declared, path)? {
            return Ok(Some(handle));
        }
        match declared {
            Some(ty)
                if ty.kind().map_err(Error::compile)? == TypeKind::Array
                    && holds_handle(ty, 0)? =>
            {
                self.declares_handle.set(true);
                other(ty).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Returns the type of the handle `declared`, a
    /// `DescriptorHandle<resource>`.
    fn handle_of(&self, declared: Type<'_>, resource: Type<'_>, path: &str) -> Result<HandleType> {
        match resource.kind().map_err(Error::compile)? {
            TypeKind::SamplerState
                if resource.name().map_err(Error::compile)? == Some("SamplerState") =>
            {
                return Ok(HandleType::Sampler);
            }
            TypeKind::Resource => {}
            _ => return other(declared),
        }
        let shape = resource.resource_shape();
        let access = resource.resource_access().ok();
        match (shape.base().ok(), access) {
            (Some(ResourceBaseShape::StructuredBuffer), Some(ResourceAccess::Read)) => {
                self.buffer_handle(declared, resource, Access::ReadOnly, path)
            }
            (Some(ResourceBaseShape::StructuredBuffer), Some(ResourceAccess::ReadWrite)) => {
                self.buffer_handle(declared, resource, Access::ReadWrite, path)
            }
            (Some(ResourceBaseShape::AccelerationStructure), _) => {
                Ok(HandleType::AccelerationStructure)
            }
            (Some(ResourceBaseShape::Texture2d), Some(ResourceAccess::Read)) => {
                let plain = !(shape.is_combined()
                    || shape.is_array()
                    || shape.is_multisample()
                    || shape.is_shadow()
                    || shape.is_feedback());
                let is_float = resource
                    .resource_result_type()
                    .is_some_and(|result| matches!(result.scalar_type(), Ok(ScalarType::Float32)));
                if plain && is_float {
                    Ok(HandleType::Texture)
                } else {
                    other(declared)
                }
            }
            _ => other(declared),
        }
    }

    /// Returns the type of the handle `declared` of the structured buffer
    /// type `buffer`, whose elements have the layout that Slang gives a
    /// parameter of that type.
    ///
    /// It is another type for a buffer that holds a handle of itself, whose
    /// description would not end, for one whose elements are no scalar,
    /// vector, structure, or handle, and for one without a layout.
    fn buffer_handle(
        &self,
        declared: Type<'_>,
        buffer: Type<'_>,
        access: Access,
        path: &str,
    ) -> Result<HandleType> {
        let key = buffer.as_raw().cast::<()>();
        let is_open = {
            let open = self.open_buffers.borrow();
            open.len() > MAX_DEPTH || open.contains(&key)
        };
        if is_open {
            return other(declared);
        }
        let layout = self
            .program
            .type_layout(buffer)
            .map_err(Error::compile)?
            .and_then(TypeLayout::element_type_layout);
        let Some(layout) = layout else {
            return other(declared);
        };
        let LayoutSize::Finite(stride) = layout.stride(ParameterCategory::Uniform).amount else {
            return other(declared);
        };
        self.open_buffers.borrow_mut().push(key);
        let element = self.element_type(layout, declared_element(buffer), path);
        self.open_buffers.borrow_mut().pop();
        match element? {
            ElementType::Composite => other(declared),
            element => Ok(HandleType::Buffer {
                access,
                stride,
                element: Box::new(element),
            }),
        }
    }
}

/// Returns the declared type of the elements of the structured buffer type
/// `buffer`.
pub(super) fn declared_element(buffer: Type<'_>) -> Option<Type<'_>> {
    buffer
        .element_type()
        .or_else(|| buffer.resource_result_type())
}

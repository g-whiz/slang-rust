use std::collections::{HashMap, HashSet};
use std::mem;
use std::ptr::NonNull;

use slang_compiler::reflection::{
    LayoutSize, ResourceAccess, ResourceBaseShape, ScalarType, Type, TypeKind, TypeLayout,
};
use slang_compiler::{BindingIndex, BindingSpace, Metadata, ParameterCategory};

use super::{
    Access, ElementType, HandleType, Position, Walk, declared_type, location_of, optional_value,
};
use crate::__private::slang_buffer_handle;
use crate::error::{Error, Result};

/// How many buffer types the walk describes for the handles of one parameter
/// before it takes every further one for another type, because a generic
/// structure can hold a handle of a buffer of an ever new type, such as
/// `Grow<Box<T>>` in `Grow<T>`.
pub(crate) const MAX_POINTEES: usize = 128;

/// The element types of the buffers that the handles of one parameter name,
/// each once, however many handles lead to it.
#[derive(Default)]
pub(super) struct Pointees {
    /// The element types, each after those that its own handles name.
    elements: Vec<ElementType>,
    /// The buffer types that the walk has met, each with its position in
    /// `elements` and its stride, or `None` for one that the walk is inside of
    /// or that has no layout.
    met: HashMap<NonNull<()>, Option<(usize, u64)>>,
    /// The number of buffers that the walk is inside of.
    depth: usize,
}

/// Returns whether code counts as reading the bindless heap, where `reported`
/// is what its metadata says and `declares_handle` whether its parameters
/// hold a handle.
///
/// Without an answer, a declared handle counts as a use, because the checks of
/// a call would otherwise be left out without a sign.
pub(super) fn counts_as_use(reported: Option<bool>, declares_handle: bool) -> bool {
    reported.unwrap_or(declares_handle)
}

fn is_handle(ty: Type<'_>) -> Result<bool> {
    ty.is_descriptor_handle().map_err(Error::compile)
}

/// Returns whether `layout`, that of a handle or of an array of them, is one of
/// numbers.
pub(super) fn is_laid_out_as_numbers(mut layout: TypeLayout<'_>) -> Result<bool> {
    loop {
        match (
            layout.kind().map_err(Error::compile)?,
            layout.element_type_layout(),
        ) {
            (TypeKind::Array, Some(element)) => layout = element,
            (kind, _) => return Ok(kind == TypeKind::Vector),
        }
    }
}

/// Returns whether a value with the layout `layout` and the declared type
/// `declared` holds a declared handle in one of its elements or fields, or is
/// one.
///
/// The fields come from the layout, because the type of a structure leaves out
/// the fields of the structure that it extends.
fn holds_handle(layout: TypeLayout<'_>, declared: Option<Type<'_>>) -> Result<bool> {
    if let Some(declared) = declared
        && is_handle(declared)?
    {
        return Ok(true);
    }
    match layout.kind().map_err(Error::compile)? {
        TypeKind::Array => layout.element_type_layout().map_or(Ok(true), |element| {
            holds_handle(element, declared.and_then(Type::element_type))
        }),
        TypeKind::Struct => {
            for field in layout.field_layouts() {
                let Some(field_layout) = field.type_layout() else {
                    return Ok(true);
                };
                if holds_handle(field_layout, declared_type(field))? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// The types that one search for hidden handles has met, so that it ends for a
/// type that leads to itself.
#[derive(Default)]
struct Met(HashSet<(NonNull<()>, bool)>);

impl Met {
    /// Records `ty`, as a value whose handles the walk records if `is_shown`,
    /// and returns whether it is new.
    fn insert(&mut self, ty: Type<'_>, is_shown: bool) -> bool {
        self.0.insert((ty.as_raw().cast(), is_shown))
    }
}

/// The place of a binding in the metadata of an entry point.
type Location = (ParameterCategory, BindingSpace, BindingIndex);

/// A parameter that leads to handles which no call can check, which code that
/// reads the bindless heap must not use.
pub(super) struct Unchecked {
    path: String,
    problem: String,
    /// The place of the binding that holds the parameter, or `None` for one
    /// among the immediates, which counts as used.
    location: Option<Location>,
}

/// What a value that can hide a handle is, for the message of its refusal.
const HIDDEN: &str = "a descriptor handle where slango cannot check it, such as in a `Tuple` or as a type that a link gives, where a `uint2` counts as a handle, in an `Optional` or an interface, or behind a pointer";

/// Returns whether a value with the layout `layout` and the declared type
/// `declared` can lead to a handle that no call can check, where the walk
/// records a handle of the value itself only if `is_shown`.
///
/// Such a value is refused because reflection does not show the handle, so the
/// crate has nothing to check. Slang gives the fields of a `Tuple` no declared
/// type, and lays a handle in one out as the numbers that represent it. It does
/// the same for an `Optional`, whose type names the type of its value, so a
/// `uint2` in an `Optional` is no handle. A type parameter or an `extern` type,
/// for which a link gives a handle or numbers, does not tell the two apart either.
/// A value of a kind whose contents
/// Slang does not describe, such as an interface, counts as one that can hold a
/// handle.
///
/// The layout, unlike the type, shows the fields of the structure that a
/// structure extends.
fn can_hide_handle(
    layout: TypeLayout<'_>,
    declared: Option<Type<'_>>,
    is_shown: bool,
    met: &mut Met,
) -> Result<bool> {
    if let Some(declared) = declared
        && is_handle(declared)?
    {
        return Ok(!is_shown);
    }
    if let Some(declared) = declared
        && let Some((layout, value)) = optional_value(layout, declared)?
    {
        return can_hide_handle(layout, Some(value), false, met);
    }
    match layout.kind().map_err(Error::compile)? {
        TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum => {
            Ok(!declares_numbers(declared)?
                && layout.ty().is_none_or(Type::represents_descriptor_handle))
        }
        TypeKind::Pointer => {
            let pointee = match layout.ty() {
                Some(ty) => ty.first_type_argument().map_err(Error::compile)?,
                None => None,
            };
            match (layout.element_type_layout(), pointee) {
                (Some(layout), Some(_)) => can_hide_handle(layout, pointee, false, met),
                (None, Some(pointee)) => type_can_hide_handle(pointee, met),
                (_, None) => Ok(true),
            }
        }
        TypeKind::Array => layout.element_type_layout().map_or(Ok(true), |element| {
            let declared = declared.and_then(Type::element_type);
            can_hide_handle(element, declared, is_shown, met)
        }),
        TypeKind::Struct => {
            let Some(ty) = layout.ty() else {
                return Ok(true);
            };
            if !met.insert(ty, is_shown) {
                return Ok(false);
            }
            let mut is_empty = true;
            for field in layout.field_layouts() {
                is_empty = false;
                let Some(field_layout) = field.type_layout() else {
                    return Ok(true);
                };
                let declared = declared_type(field);
                let is_shown = is_shown && declared.is_some();
                if can_hide_handle(field_layout, declared, is_shown, met)? {
                    return Ok(true);
                }
            }
            let size = layout.size(ParameterCategory::Uniform).amount;
            Ok(is_empty && size != LayoutSize::Finite(0))
        }
        _ => Ok(true),
    }
}

/// Returns whether the declared type `declared` is one of numbers, and not
/// missing or one that a link replaces.
fn declares_numbers(declared: Option<Type<'_>>) -> Result<bool> {
    let kind = declared
        .map(Type::kind)
        .transpose()
        .map_err(Error::compile)?;
    Ok(matches!(
        kind,
        Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum)
    ))
}

impl Walk<'_> {
    /// Returns the element types of the buffers that the handles of the
    /// parameter name which the walk has just described, and starts anew for
    /// the next parameter.
    pub(super) fn take_pointees(&self) -> Vec<ElementType> {
        mem::take(&mut *self.pointees.borrow_mut()).elements
    }

    /// Returns the name of `ty`, without its type arguments behind more than
    /// one handle, because the name of `Grow<Pair<T, T>>` in `Grow<T>` doubles
    /// with each.
    pub(super) fn type_name(&self, ty: Type<'_>) -> Result<String> {
        if self.pointees.borrow().depth <= 1 {
            return ty.full_name().map_err(Error::compile);
        }
        short_name(ty)
    }

    fn other(&self, ty: Type<'_>) -> Result<HandleType> {
        Ok(HandleType::Other {
            name: self.type_name(ty)?,
        })
    }

    /// Returns whether the code of the entry point of the walk, whose
    /// metadata is `metadata`, counts as reading the bindless heap.
    ///
    /// Fails with [`ErrorKind::UnsupportedParameter`] when it does and also
    /// uses a parameter that leads to handles which no call can check.
    pub(super) fn uses_heap(&self, metadata: &Metadata) -> Result<bool> {
        let uses = counts_as_use(
            metadata.uses_bindless_resource_heap(),
            self.declares_handle.get(),
        );
        if !uses {
            return Ok(false);
        }
        for parameter in &self.unchecked {
            let is_used = match parameter.location {
                Some((category, space, index)) => metadata
                    .is_parameter_location_used(category, space, index)
                    .map_err(Error::compile)?,
                None => true,
            };
            if is_used {
                return Err(self.unsupported(&parameter.path, &parameter.problem));
            }
        }
        Ok(true)
    }

    /// Records the structured buffer of the type `buffer` at `path`, whose
    /// elements have the layout `element`, when no call can check the handles
    /// that they can lead to.
    pub(super) fn note_unchecked(
        &mut self,
        buffer: Type<'_>,
        element: TypeLayout<'_>,
        path: &str,
        categories: &[ParameterCategory],
        here: Position,
    ) -> Result<()> {
        if can_hide_handle(
            element,
            buffer.structured_buffer_element(),
            true,
            &mut Met::default(),
        )? {
            let name = buffer.full_name().map_err(Error::compile)?;
            self.unchecked.push(Unchecked {
                path: path.to_owned(),
                problem: format!(
                    "a `{name}` in code that reaches resources through handles, with elements that can hold {HIDDEN}"
                ),
                location: Some(location(categories, here)),
            });
        }
        Ok(())
    }

    /// Records the pointer or the plain value at `path`, with the layout
    /// `layout` and the declared type `declared`, when it can hide a handle.
    /// [`Walk::locate_unchecked`] gives it the place of its block.
    pub(super) fn note_unchecked_value(
        &mut self,
        layout: TypeLayout<'_>,
        declared: Option<Type<'_>>,
        path: &str,
    ) -> Result<()> {
        if can_hide_handle(layout, declared, true, &mut Met::default())? {
            self.declares_handle.set(true);
            self.unchecked.push(Unchecked {
                path: path.to_owned(),
                problem: format!(
                    "a value in code that reaches resources through handles that can hold {HIDDEN}"
                ),
                location: None,
            });
        }
        Ok(())
    }

    /// Gives the place of a block, whose container uses `categories` and lies
    /// at `here`, to each value of the block that the walk recorded as
    /// unchecked after the first `start` parameters.
    pub(super) fn locate_unchecked(
        &mut self,
        start: usize,
        categories: &[ParameterCategory],
        here: Position,
    ) {
        for parameter in self.unchecked.iter_mut().skip(start) {
            parameter
                .location
                .get_or_insert_with(|| location(categories, here));
        }
    }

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
        if is_handle(declared)? {
            self.declares_handle.set(true);
            return match declared.first_type_argument().map_err(Error::compile)? {
                Some(resource) => self.handle_of(declared, resource, path).map(Some),
                None => self.other(declared).map(Some),
            };
        }
        let mut element = declared;
        while element.kind().map_err(Error::compile)? == TypeKind::Array {
            let Some(inner) = element.element_type() else {
                return Ok(None);
            };
            element = inner;
        }
        if !is_handle(element)? {
            return Ok(None);
        }
        self.declares_handle.set(true);
        self.other(declared).map(Some)
    }

    /// Returns the handle that an element or a field of the declared type
    /// `declared` in a structured buffer is, as [`Walk::handle`] does, and
    /// also one of another type for an array of structures that hold a
    /// handle, because no Rust type matches either.
    pub(super) fn element_handle(
        &self,
        layout: TypeLayout<'_>,
        declared: Option<Type<'_>>,
        path: &str,
    ) -> Result<Option<HandleType>> {
        if let Some(handle) = self.handle(declared, path)? {
            return Ok(Some(handle));
        }
        match declared {
            Some(ty)
                if ty.kind().map_err(Error::compile)? == TypeKind::Array
                    && holds_handle(layout, declared)? =>
            {
                self.declares_handle.set(true);
                self.other(ty).map(Some)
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
            _ => return self.other(declared),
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
                    self.other(declared)
                }
            }
            _ => self.other(declared),
        }
    }

    /// Returns the type of the handle `declared` of the structured buffer
    /// type `buffer`, whose elements have the layout that Slang gives a
    /// parameter of that type.
    ///
    /// It is another type for a buffer that leads back to a handle of itself,
    /// whose description would not end, for one without a layout, and for a new
    /// one after [`MAX_POINTEES`] others.
    fn buffer_handle(
        &self,
        declared: Type<'_>,
        buffer: Type<'_>,
        access: Access,
        path: &str,
    ) -> Result<HandleType> {
        let key = buffer.as_raw().cast::<()>();
        let (met, count) = {
            let pointees = self.pointees.borrow();
            (pointees.met.get(&key).copied(), pointees.met.len())
        };
        match met {
            Some(Some((pointee, stride))) => {
                return Ok(HandleType::Buffer {
                    access,
                    stride,
                    pointee,
                });
            }
            Some(None) => return self.other(declared),
            None if count >= MAX_POINTEES => return shortened(buffer, access),
            None => {}
        }
        self.pointees.borrow_mut().met.insert(key, None);
        let layout = self
            .program
            .type_layout(buffer)
            .map_err(Error::compile)?
            .and_then(TypeLayout::element_type_layout);
        let Some(layout) = layout else {
            return self.other(declared);
        };
        let LayoutSize::Finite(stride) = layout.stride(ParameterCategory::Uniform).amount else {
            return self.other(declared);
        };
        self.pointees.borrow_mut().depth += 1;
        let element = self.element_type(layout, buffer.structured_buffer_element(), path);
        let mut pointees = self.pointees.borrow_mut();
        pointees.depth -= 1;
        let element = element?;
        let pointee = pointees.elements.len();
        pointees.elements.push(element);
        pointees.met.insert(key, Some((pointee, stride)));
        Ok(HandleType::Buffer {
            access,
            stride,
            pointee,
        })
    }
}

/// Returns the type of a handle of the structured buffer type `buffer` that
/// the walk does not describe, with the name of its elements without type
/// arguments, because the full name of an ever new type can double with each.
fn shortened(buffer: Type<'_>, access: Access) -> Result<HandleType> {
    let element = match buffer.structured_buffer_element() {
        Some(element) => short_name(element)?,
        None => NAMELESS.to_owned(),
    };
    Ok(HandleType::Other {
        name: slang_buffer_handle(access, &element),
    })
}

/// What stands for the name of a type that Slang gives none.
const NAMELESS: &str = "a type without a name";

/// Returns the name of `ty` without its type arguments, in which an array has
/// the name of its innermost elements and its lengths, from the innermost to
/// the outermost as in its full name, because Slang calls every array `Array`.
fn short_name(ty: Type<'_>) -> Result<String> {
    let mut element = ty;
    let mut lengths = Vec::new();
    while element.kind().map_err(Error::compile)? == TypeKind::Array {
        lengths.push(match element.element_count() {
            LayoutSize::Finite(length) => length.to_string(),
            _ => String::new(),
        });
        let Some(inner) = element.element_type() else {
            break;
        };
        element = inner;
    }
    lengths.reverse();
    let name = element.name().map_err(Error::compile)?.unwrap_or(NAMELESS);
    Ok(name.to_owned() + &super::subscripts(&lengths))
}

/// Returns whether a value of the type `ty`, which a pointer names and for
/// which Slang gives no layout, can lead to a handle.
///
/// Slang ends the layout of a type that leads to itself, so this search reads
/// the types, which do not show what a structure extends.
fn type_can_hide_handle(ty: Type<'_>, met: &mut Met) -> Result<bool> {
    let mut open = vec![ty];
    while let Some(ty) = open.pop() {
        if is_handle(ty)? {
            return Ok(true);
        }
        let part = match ty.kind().map_err(Error::compile)? {
            TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum => continue,
            TypeKind::Array => ty.element_type(),
            TypeKind::Pointer => ty.first_type_argument().map_err(Error::compile)?,
            TypeKind::Struct if !met.insert(ty, false) => continue,
            TypeKind::Struct if ty.fields().next().is_some() => {
                for field in ty.fields() {
                    match field.ty() {
                        Some(field) => open.push(field),
                        None => return Ok(true),
                    }
                }
                continue;
            }
            TypeKind::Struct => ty.optional_value().map_err(Error::compile)?,
            _ => None,
        };
        match part {
            Some(part) => open.push(part),
            None => return Ok(true),
        }
    }
    Ok(false)
}

/// Returns the place in the metadata of an entry point of a binding at `here`
/// whose type uses `categories`.
fn location(categories: &[ParameterCategory], here: Position) -> Location {
    let (category, space, index) = location_of(categories, here);
    (category, BindingSpace::new(space), BindingIndex::new(index))
}

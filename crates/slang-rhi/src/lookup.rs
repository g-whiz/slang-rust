use std::ffi::CStr;
use std::ops::Range;
use std::ptr::NonNull;

use slang_compiler::reflection::{ResourceAccess, Type};
use slang_compiler_sys::{
    ISlangBlob, SLANG_UNBOUNDED_SIZE, SLANG_UNKNOWN_SIZE, SlangBindingType, SlangImageFormat,
    SlangParameterCategory, SlangReflectionType, SlangReflectionTypeLayout,
    SlangReflectionVariable, SlangResourceShape, SlangScalarType, SlangTypeKind,
    TypeLayoutReflection, spReflectionGeneric_GetConcreteIntVal,
    spReflectionGeneric_GetValueParameter, spReflectionGeneric_GetValueParameterCount,
    spReflectionType_GetElementCount, spReflectionType_GetFullName,
    spReflectionType_GetGenericContainer, spReflectionType_GetName,
    spReflectionType_GetResourceResultType, spReflectionType_GetResourceShape,
    spReflectionType_GetScalarType, spReflectionTypeLayout_GetElementStride,
    spReflectionTypeLayout_GetElementTypeLayout, spReflectionTypeLayout_GetFieldByIndex,
    spReflectionTypeLayout_GetFieldCount, spReflectionTypeLayout_GetSize,
    spReflectionTypeLayout_GetType, spReflectionTypeLayout_findFieldIndexByName,
    spReflectionTypeLayout_getAlignment, spReflectionTypeLayout_getBindingRangeBindingCount,
    spReflectionTypeLayout_getBindingRangeCount, spReflectionTypeLayout_getBindingRangeImageFormat,
    spReflectionTypeLayout_getBindingRangeLeafTypeLayout,
    spReflectionTypeLayout_getBindingRangeLeafVariable, spReflectionTypeLayout_getBindingRangeType,
    spReflectionTypeLayout_getFieldBindingRangeOffset, spReflectionTypeLayout_getKind,
    spReflectionVariable_GetName, spReflectionVariableLayout_GetOffset,
    spReflectionVariableLayout_GetTypeLayout, spReflectionVariableLayout_GetVariable,
};

use crate::format::TexelKind;
use crate::guard;
use crate::owned::Owned;
use crate::shader_object::{BindingRange, RangeKind, ShaderOffset, TextureType};
use crate::texture::TextureDimension;

/// The name that Slang gives the base of a structure that inherits.
const BASE: &str = "$base";

/// The element type layout of a shader object, which Slang's reflection
/// describes, read only through the reflection functions of Slang.
///
/// Its invariant is that `raw` points to a live type layout of Slang, which
/// stays alive while the value lives. A shader object holds the layout of
/// its program, which holds the Slang program that owns the type layout, and
/// the value lives only inside one method of a borrow of that object.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ElementLayout {
    raw: NonNull<SlangReflectionTypeLayout>,
}

impl ElementLayout {
    /// Wraps the element type layout that a shader object returned.
    ///
    /// # Safety
    ///
    /// `raw` points to a live type layout of Slang that stays alive while the
    /// returned value lives. Breaking this is undefined behaviour.
    pub(crate) unsafe fn new(raw: NonNull<TypeLayoutReflection>) -> Self {
        Self {
            raw: raw.cast::<SlangReflectionTypeLayout>(),
        }
    }

    /// Finds a field of the layout by its path, the names of the fields of
    /// nested structures with a full stop between them, as the shader cursor
    /// of slang-rhi adds the offsets of the fields along the path, or returns
    /// `None` when [`ElementLayout::find_field`] finds no field for a name or
    /// a sum does not fit a `u32`.
    pub(crate) fn find_path(self, path: &str) -> Option<ShaderOffset> {
        let mut names = path.split('.');
        let (mut offset, mut layout) = self.find_field(names.next()?)?;
        for name in names {
            let (field, inner) = layout.find_field(name)?;
            offset = field.within(offset)?;
            layout = inner;
        }
        Some(offset)
    }

    /// Returns the path that finds the field that `path` leaves out the name `$base`
    /// for, or `None` when `path` names no field that a structure inherits.
    pub(crate) fn inherited_path(self, path: &str) -> Option<String> {
        let mut found = Vec::new();
        let mut layout = self;
        let mut is_inherited = false;
        for name in path.split('.') {
            layout = loop {
                if let Some((_, inner)) = layout.find_field(name) {
                    break inner;
                }
                layout = layout.find_field(BASE)?.1;
                found.push(BASE);
                is_inherited = true;
            };
            found.push(name);
        }
        is_inherited.then(|| found.join("."))
    }

    /// Finds a field of the layout by its name, as the shader cursor of
    /// slang-rhi finds a field of a structure, with the size of its uniform
    /// data, the number of its binding ranges, and its layout, or returns
    /// `None` when the layout is not a structure or has no field of that name,
    /// or when a number of the field does not fit a `u32`.
    fn find_field(self, name: &str) -> Option<(ShaderOffset, Self)> {
        if self.kind() != SlangTypeKind::SLANG_TYPE_KIND_STRUCT {
            return None;
        }
        let index = self.field_index(name)?;
        let (uniform_offset, field_type) = self.field(index)?;
        let binding_range = self.field_binding_range(index)?;
        let offset = ShaderOffset::new(
            u32::try_from(uniform_offset).ok()?,
            u32::try_from(field_type.uniform_size()).ok()?,
            u32::try_from(binding_range).ok()?,
            u32::try_from(field_type.binding_range_count()).ok()?,
        )
        .array(field_type.kind() == SlangTypeKind::SLANG_TYPE_KIND_ARRAY);
        Some((offset, field_type))
    }

    /// Returns the index of the field named `name` of the layout, which is a
    /// structure, or `None` when no field has that name.
    ///
    /// Slang reads the variable of every field up to the one that it finds, and it
    /// crashes at a part of a `Tuple`, which has none, and at the base of a structure
    /// that inherits, which is no variable and has the name `$base`. The layout of an
    /// `Optional` can be that of a `Tuple`. The names of such a layout are compared
    /// here.
    fn field_index(self, name: &str) -> Option<u32> {
        let mut names =
            (0..self.field_count()).map(|index| self.field_variable(index).and_then(variable_name));
        if names
            .clone()
            .any(|found| found.is_none_or(|found| found.to_bytes() == BASE.as_bytes()))
        {
            let index = names
                .position(|found| found.is_some_and(|found| found.to_bytes() == name.as_bytes()))?;
            return u32::try_from(index).ok();
        }
        let raw = self.raw.as_ptr();
        let range = name.as_bytes().as_ptr_range();
        let index = guard::call("spReflectionTypeLayout_findFieldIndexByName", || {
            // SAFETY: `raw` is live, and the two pointers delimit the bytes
            // of `name`, which Slang reads only during the call and which
            // need no terminating NUL.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_findFieldIndexByName(
                    raw,
                    range.start.cast(),
                    range.end.cast(),
                )
            }
        });
        u32::try_from(index).ok()
    }

    /// Returns the variable of the field at `index`, which is below the number of
    /// fields, or `None` for a field that no variable declares.
    fn field_variable(self, index: u32) -> Option<NonNull<SlangReflectionVariable>> {
        let raw = self.raw.as_ptr();
        let field = guard::call("spReflectionTypeLayout_GetFieldByIndex", || {
            // SAFETY: `raw` is live, and the caller passes an index below the count
            // of fields that Slang reported for it.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetFieldByIndex(raw, index)
            }
        });
        let field = NonNull::new(field)?;
        NonNull::new(guard::call(
            "spReflectionVariableLayout_GetVariable",
            || {
                // SAFETY: `field` is a non-null variable layout that the live type
                // layout owns.
                unsafe {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionVariableLayout_GetVariable(field.as_ptr())
                }
            },
        ))
    }

    /// Returns the index of the first binding range of the field at `index`,
    /// which the caller has found in the layout, or `None` when `index` does
    /// not fit an `isize`.
    fn field_binding_range(self, index: u32) -> Option<isize> {
        let raw = self.raw.as_ptr();
        let index = isize::try_from(index).ok()?;
        let range = guard::call("spReflectionTypeLayout_getFieldBindingRangeOffset", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live,
            // and `index` is the index of one of its fields.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_getFieldBindingRangeOffset(raw, index)
            }
        });
        Some(range)
    }

    /// Returns the kind of the type of the layout.
    fn kind(self) -> SlangTypeKind {
        let raw = self.raw.as_ptr();
        guard::call("spReflectionTypeLayout_getKind", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_getKind(raw)
            }
        })
    }

    /// Returns the number of fields of the layout, which is 0 for a layout
    /// that is not a structure.
    fn field_count(self) -> u32 {
        let raw = self.raw.as_ptr();
        guard::call("spReflectionTypeLayout_GetFieldCount", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetFieldCount(raw)
            }
        })
    }

    /// Returns the byte offset of the uniform data of the field at `index`,
    /// and the layout of the field, or `None` when `index` is not below the
    /// number of fields.
    fn field(self, index: u32) -> Option<(usize, Self)> {
        if index >= self.field_count() {
            return None;
        }
        let raw = self.raw.as_ptr();
        let field = guard::call("spReflectionTypeLayout_GetFieldByIndex", || {
            // SAFETY: `raw` is live, and `index` is below the count of fields
            // that Slang reported for it.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetFieldByIndex(raw, index)
            }
        });
        let field = NonNull::new(field)?;
        let uniform_offset = guard::call("spReflectionVariableLayout_GetOffset", || {
            // SAFETY: `field` is a non-null variable layout that the live
            // type layout owns.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionVariableLayout_GetOffset(
                    field.as_ptr(),
                    SlangParameterCategory::SLANG_PARAMETER_CATEGORY_UNIFORM,
                )
            }
        });
        let field_type = guard::call("spReflectionVariableLayout_GetTypeLayout", || {
            // SAFETY: `field` is a non-null variable layout that the live
            // type layout owns.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionVariableLayout_GetTypeLayout(field.as_ptr())
            }
        });
        let field_type = Self {
            raw: NonNull::new(field_type)?,
        };
        Some((uniform_offset, field_type))
    }

    /// Returns the layout of the elements of an array, or of the values that
    /// a pointer points to, or `None` when Slang reports none.
    fn element(self) -> Option<Self> {
        let raw = self.raw.as_ptr();
        let element = guard::call("spReflectionTypeLayout_GetElementTypeLayout", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetElementTypeLayout(raw)
            }
        });
        NonNull::new(element).map(|raw| Self { raw })
    }

    /// Returns the distance in bytes between two elements of an array in its
    /// uniform data.
    fn element_stride(self) -> usize {
        let raw = self.raw.as_ptr();
        guard::call("spReflectionTypeLayout_GetElementStride", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetElementStride(
                    raw,
                    SlangParameterCategory::SLANG_PARAMETER_CATEGORY_UNIFORM,
                )
            }
        })
    }

    /// Returns the alignment in bytes of the uniform data of the layout,
    /// which is not positive when Slang knows none.
    fn uniform_alignment(self) -> i32 {
        let raw = self.raw.as_ptr();
        guard::call("spReflectionTypeLayout_getAlignment", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_getAlignment(
                    raw,
                    SlangParameterCategory::SLANG_PARAMETER_CATEGORY_UNIFORM,
                )
            }
        })
    }

    /// Returns the first value that holds an address or a handle of the
    /// device among those whose uniform data overlaps the bytes `range` of
    /// the layout, with the byte offset of the value, or `None` when the
    /// bytes hold plain numbers only.
    ///
    /// Every kind other than a number, a vector, a matrix, an enumeration,
    /// and a structure or an array of them counts as such a value. A pointer
    /// is one on every device that has pointers, and so is a resource on a
    /// device that keeps the address of a buffer in the uniform data, such
    /// as CUDA and the CPU. A structure without fields that takes uniform data
    /// counts too, because Slang shows a type of its own that holds an address
    /// so, such as a `TensorView`.
    pub(crate) fn address_in(self, range: Range<usize>) -> Option<AddressAt> {
        let range = range.start..range.end.min(self.uniform_size());
        if range.is_empty() {
            return None;
        }
        match self.kind() {
            SlangTypeKind::SLANG_TYPE_KIND_SCALAR
            | SlangTypeKind::SLANG_TYPE_KIND_VECTOR
            | SlangTypeKind::SLANG_TYPE_KIND_MATRIX
            | SlangTypeKind::SLANG_TYPE_KIND_ENUM => None,
            SlangTypeKind::SLANG_TYPE_KIND_STRUCT if self.field_count() == 0 => Some(AddressAt {
                offset: 0,
                held: Held::Undescribed,
                in_array: false,
            }),
            SlangTypeKind::SLANG_TYPE_KIND_STRUCT => (0..self.field_count()).find_map(|index| {
                let (offset, field) = self.field(index)?;
                let start = range.start.saturating_sub(offset);
                let end = range.end.saturating_sub(offset);
                field.address_in(start..end)?.moved(offset)
            }),
            SlangTypeKind::SLANG_TYPE_KIND_ARRAY => {
                let Some(element) = self.element() else {
                    return Some(AddressAt {
                        offset: 0,
                        held: Held::Resource,
                        in_array: false,
                    });
                };
                elements_in(&range, self.element_stride())
                    .into_iter()
                    .find_map(|(offset, range)| {
                        let address = element.address_in(range)?.moved(offset)?;
                        Some(AddressAt {
                            in_array: true,
                            ..address
                        })
                    })
            }
            SlangTypeKind::SLANG_TYPE_KIND_POINTER => Some(AddressAt {
                offset: 0,
                held: Held::Pointer(self.pointee()),
                in_array: false,
            }),
            _ => Some(AddressAt {
                offset: 0,
                held: Held::Resource,
                in_array: false,
            }),
        }
    }

    /// Returns what a place in a buffer has to offer for the values that the
    /// pointer of the layout points to.
    fn pointee(self) -> Pointee {
        self.element().map_or(Pointee::UNSIZED, |element| {
            Pointee::new(element.uniform_size(), element.uniform_alignment())
        })
    }

    /// Returns the number of binding ranges of the layout.
    fn binding_range_count(self) -> isize {
        let raw = self.raw.as_ptr();
        guard::call("spReflectionTypeLayout_getBindingRangeCount", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_getBindingRangeCount(raw)
            }
        })
    }

    /// Returns the size in bytes of the uniform data of the layout.
    pub(crate) fn uniform_size(self) -> usize {
        let raw = self.raw.as_ptr();
        guard::call("spReflectionTypeLayout_GetSize", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetSize(
                    raw,
                    SlangParameterCategory::SLANG_PARAMETER_CATEGORY_UNIFORM,
                )
            }
        })
    }

    /// Returns the place in the uniform data of the bindings of the binding
    /// range at `range`, which it finds from the start of the layout as the
    /// shader cursor of slang-rhi does, or `None` when no resource of the
    /// layout has that range.
    fn uniform_place(self, mut range: isize) -> Option<UniformPlace> {
        let mut place = UniformPlace::default();
        let mut layout = self;
        loop {
            match layout.kind() {
                SlangTypeKind::SLANG_TYPE_KIND_STRUCT => {
                    let (start, field, inside) = (0..layout.field_count()).find_map(|index| {
                        let inside = range.checked_sub(layout.field_binding_range(index)?)?;
                        let (start, field) = layout.field(index)?;
                        (0..field.binding_range_count())
                            .contains(&inside)
                            .then_some((start, field, inside))
                    })?;
                    place.start = place.start.checked_add(start)?;
                    (layout, range) = (field, inside);
                }
                SlangTypeKind::SLANG_TYPE_KIND_ARRAY => {
                    place
                        .arrays
                        .push((layout.element_count()?, layout.element_stride()));
                    layout = layout.element()?;
                }
                _ => return (range == 0).then_some(place),
            }
        }
    }

    /// Returns the number of elements of an array, or `None` when Slang
    /// reports no type for the layout.
    fn element_count(self) -> Option<usize> {
        let ty = self.type_of()?;
        Some(guard::call("spReflectionType_GetElementCount", || {
            // SAFETY: `ty` is a live type of the live type layout.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionType_GetElementCount(ty.as_ptr())
            }
        }))
    }

    /// Returns the binding range at `index` with the place of its binding
    /// `element` in the uniform data, or `None` when the layout has no range
    /// at that index.
    pub(crate) fn binding_range(self, index: u32, element: u32) -> Option<BindingRange> {
        let raw = self.raw.as_ptr();
        let count = self.binding_range_count();
        let index = isize::try_from(index).ok().filter(|index| *index < count)?;
        let binding_count = guard::call(
            "spReflectionTypeLayout_getBindingRangeBindingCount",
            || {
                // SAFETY: `raw` is live, and `index` is below the count of
                // binding ranges that Slang reported for it.
                unsafe {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionTypeLayout_getBindingRangeBindingCount(raw, index)
                }
            },
        );
        let binding_type = guard::call("spReflectionTypeLayout_getBindingRangeType", || {
            // SAFETY: `raw` is live, and `index` is below the count of
            // binding ranges that Slang reported for it.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_getBindingRangeType(raw, index)
            }
        });
        let leaf = match binding_type {
            SlangBindingType::SLANG_BINDING_TYPE_TEXTURE
            | SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TETURE
            | SlangBindingType::SLANG_BINDING_TYPE_SAMPLER => self.leaf_type(index),
            _ => None,
        };
        let texture = leaf.map_or(TextureType::UNKNOWN, |leaf| {
            let result = leaf_result(leaf);
            let declared = if needs_format(binding_type, texel_kind(result)) {
                self.declared_format(index, leaf)
            } else {
                Some(SlangImageFormat::SLANG_IMAGE_FORMAT_unknown)
            };
            texture_type(leaf_shape(leaf), result, declared)
        });
        let comparison = leaf.is_some_and(leaf_is_comparison_sampler);
        Some(BindingRange {
            binding_count,
            kind: range_kind(binding_type, texture, comparison),
            uniform_offset: self
                .uniform_place(index)
                .and_then(|place| place.binding(element)),
        })
    }

    /// Returns the format that the code of the shader gives the texture of the
    /// binding range at `index`, which is below the count of binding ranges and
    /// whose leaf has the type `leaf`, or the unknown format when it gives none.
    /// Returns `None` when the reflection does not tell, which is so for a block
    /// whose element is itself a texture, because the range has no variable.
    fn declared_format(
        self,
        index: isize,
        leaf: NonNull<SlangReflectionType>,
    ) -> Option<SlangImageFormat> {
        match self.image_format(index)? {
            SlangImageFormat::SLANG_IMAGE_FORMAT_unknown => leaf_format(leaf),
            declared => Some(declared),
        }
    }

    /// Returns the format that the parameter of the binding range at `index`,
    /// which is below the count of binding ranges, declares for its texture,
    /// or the unknown format when it declares none. Returns `None` when the range
    /// has no variable that could declare it.
    ///
    /// Slang adds a declaration to a parameter that has none and whose elements
    /// are 1, 2, or 4 components of `half` or of integers of 8, 16, or 32 bits,
    /// or one integer of 64 bits, with the format of those elements, and gives it
    /// here. It adds none when the elements are a parameter of a generic.
    fn image_format(self, index: isize) -> Option<SlangImageFormat> {
        let raw = self.raw.as_ptr();
        self.leaf_variable(index)?;
        Some(guard::call(
            "spReflectionTypeLayout_getBindingRangeImageFormat",
            || {
                // SAFETY: the invariant of `ElementLayout` keeps `raw` live, `index`
                // is below the count of binding ranges that Slang reported for it,
                // and the range has the leaf variable that Slang reads the format
                // from without a null check.
                unsafe {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionTypeLayout_getBindingRangeImageFormat(raw, index)
                }
            },
        ))
    }

    /// Returns the variable of the parameter of the binding range at `index`,
    /// which is below the count of binding ranges, or `None` when Slang reports
    /// none.
    fn leaf_variable(self, index: isize) -> Option<NonNull<SlangReflectionVariable>> {
        let raw = self.raw.as_ptr();
        NonNull::new(guard::call(
            "spReflectionTypeLayout_getBindingRangeLeafVariable",
            || {
                // SAFETY: the invariant of `ElementLayout` keeps `raw` live, and
                // `index` is below the count of binding ranges that Slang
                // reported for it.
                unsafe {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionTypeLayout_getBindingRangeLeafVariable(raw, index)
                }
            },
        ))
    }

    /// Returns the name of the parameter of the binding range at `index`, or
    /// `None` when the layout has no range there or Slang gives no name.
    pub(crate) fn parameter_name(self, index: u32) -> Option<String> {
        let count = self.binding_range_count();
        let index = isize::try_from(index).ok().filter(|index| *index < count)?;
        let name = variable_name(self.leaf_variable(index)?)?;
        Some(name.to_string_lossy().into_owned())
    }

    /// Returns the type of the leaf of the binding range at `index`, which is
    /// below the count of binding ranges, or `None` when Slang reports none.
    fn leaf_type(self, index: isize) -> Option<NonNull<SlangReflectionType>> {
        let raw = self.raw.as_ptr();
        let leaf = guard::call(
            "spReflectionTypeLayout_getBindingRangeLeafTypeLayout",
            || {
                // SAFETY: the invariant of `ElementLayout` keeps `raw` live, and
                // `index` is below the count of binding ranges that Slang
                // reported for it.
                unsafe {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionTypeLayout_getBindingRangeLeafTypeLayout(raw, index)
                }
            },
        );
        Self {
            raw: NonNull::new(leaf)?,
        }
        .type_of()
    }

    /// Returns the type of the layout, or `None` when Slang reports none.
    fn type_of(self) -> Option<NonNull<SlangReflectionType>> {
        let raw = self.raw.as_ptr();
        let ty = guard::call("spReflectionTypeLayout_GetType", || {
            // SAFETY: the invariant of `ElementLayout` keeps `raw` live.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionTypeLayout_GetType(raw)
            }
        });
        NonNull::new(ty)
    }
}

/// The place in the uniform data of a shader object of the bindings of one
/// binding range, on a device that keeps an address or a handle of each
/// resource there. On another device, slang-rhi does not read the place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UniformPlace {
    /// The byte offset of the first binding.
    start: usize,
    /// The number of elements and the distance in bytes between them of each
    /// array around the resource, the outermost array first.
    arrays: Vec<(usize, usize)>,
}

impl UniformPlace {
    /// Returns the byte offset of the binding `element` of the range, which
    /// counts through the elements of the innermost array first, or `None`
    /// when the arrays have no such element or the offset does not fit a
    /// `u32`.
    fn binding(&self, element: u32) -> Option<u32> {
        let mut rest = usize::try_from(element).ok()?;
        let mut offset = self.start;
        for (count, stride) in self.arrays.iter().rev() {
            let index = rest.checked_rem(*count)?;
            offset = offset.checked_add(index.checked_mul(*stride)?)?;
            rest /= count;
        }
        u32::try_from(offset).ok().filter(|_| rest == 0)
    }
}

/// What a value in the uniform data of a shader object holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Held {
    /// The address of the values that it points to.
    Pointer(Pointee),
    /// An address or a handle that a binding sets, such as that of a resource.
    Resource,
    /// Something that Slang does not describe, in a structure without fields.
    Undescribed,
}

/// A value in the uniform data of a shader object that holds an address or a
/// handle of the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AddressAt {
    /// The byte offset of the value.
    pub(crate) offset: usize,
    pub(crate) held: Held,
    /// Whether the value is in an element of an array.
    pub(crate) in_array: bool,
}

impl AddressAt {
    /// Returns the value with its offset from a place `outer` bytes before,
    /// or `None` when the sum does not fit a `usize`.
    fn moved(self, outer: usize) -> Option<Self> {
        Some(Self {
            offset: self.offset.checked_add(outer)?,
            ..self
        })
    }
}

/// The size and the alignment in bytes of the values that a pointer points
/// to, neither of which is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pointee {
    /// The size, or `None` when it depends on a length that Slang cannot
    /// compute, such as a product of constants of the link.
    pub(crate) size: Option<u64>,
    pub(crate) alignment: u64,
}

impl Pointee {
    /// The size and the alignment for values without a size of their own, such
    /// as those of a `void*`: those of a vector of four 32-bit numbers, the
    /// largest vector of such numbers.
    const UNSIZED: Self = Self {
        size: Some(16),
        alignment: 16,
    };

    /// Returns the size and the alignment that Slang reports, or
    /// [`Pointee::UNSIZED`] when `size` is 0 or the value with which Slang marks
    /// a size without an end, or when `alignment` is not positive. The value with
    /// which Slang marks a size that it does not know gives no size.
    fn new(size: usize, alignment: i32) -> Self {
        if size == SLANG_UNKNOWN_SIZE {
            return Self {
                size: None,
                ..Self::UNSIZED
            };
        }
        match (u64::try_from(size), u64::try_from(alignment)) {
            (Ok(bytes), Ok(alignment))
                if ![0, SLANG_UNBOUNDED_SIZE].contains(&size) && alignment > 0 =>
            {
                Self {
                    size: Some(bytes),
                    alignment,
                }
            }
            _ => Self::UNSIZED,
        }
    }
}

/// Returns the elements of an array with the stride `stride` that the bytes
/// `range` of the array overlap, each with its offset and the bytes of the
/// range inside it, as at most two elements: the first one, and the second
/// one, which covers every byte of an element that a later one covers.
fn elements_in(range: &Range<usize>, stride: usize) -> Vec<(usize, Range<usize>)> {
    let Some(inside) = range.start.checked_rem(stride) else {
        return Vec::new();
    };
    let first = range.start - inside;
    let end = range.end - first;
    let mut elements = vec![(first, inside..end.min(stride))];
    if end > stride {
        elements.push((first + stride, 0..(end - stride).min(stride)));
    }
    elements
}

/// Returns the resource shape of the live type `ty`.
fn leaf_shape(ty: NonNull<SlangReflectionType>) -> SlangResourceShape {
    guard::call("spReflectionType_GetResourceShape", || {
        // SAFETY: `ty` is a live type.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionType_GetResourceShape(ty.as_ptr())
        }
    })
}

/// Returns the name of the type `ty` with its arguments, such as
/// `RWTexture2D<unorm vector<float,4>>`, or `None` when Slang gives none.
fn leaf_full_name(ty: NonNull<SlangReflectionType>) -> Option<String> {
    let mut out: *mut ISlangBlob = std::ptr::null_mut();
    let result = guard::call("spReflectionType_GetFullName", || {
        // SAFETY: `ty` is a live type, and `out` is a live out-pointer.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionType_GetFullName(ty.as_ptr(), &raw mut out)
        }
    });
    // SAFETY: `out` is null, or Slang returned a live blob in it with one
    // reference added for the caller, which nothing else owns.
    let blob = unsafe { Owned::<ISlangBlob>::adopt(out) }?;
    if result.0 < 0 {
        return None;
    }
    let data = guard::call("ISlangBlob::getBufferPointer", || {
        // SAFETY: `blob` owns a reference to the live blob.
        unsafe { ISlangBlob::getBufferPointer(blob.as_ptr()) }
    })
    .cast::<u8>();
    let len = guard::call("ISlangBlob::getBufferSize", || {
        // SAFETY: as above.
        unsafe { ISlangBlob::getBufferSize(blob.as_ptr()) }
    });
    if data.is_null() || len == 0 {
        return Some(String::new());
    }
    // SAFETY: the blob owns `len` readable bytes at `data`, which it neither
    // moves nor changes, and `blob` outlives the slice.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Returns the name of the variable `variable`, which a live type layout or a
/// generic of one owns, or `None` when Slang gives none.
fn variable_name<'a>(variable: NonNull<SlangReflectionVariable>) -> Option<&'a CStr> {
    let name = guard::call("spReflectionVariable_GetName", || {
        // SAFETY: `variable` is a variable that a live type layout keeps.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionVariable_GetName(variable.as_ptr())
        }
    });
    NonNull::new(name.cast_mut()).map(|name| {
        // SAFETY: Slang returns a NUL-terminated name that it keeps for as long
        // as the variable, and every caller drops the name before the layout.
        unsafe { CStr::from_ptr(name.as_ptr()) }
    })
}

/// Returns the argument of the live type `ty` for the parameter `format` of the
/// generic texture of Slang, or `None` when the type has no such parameter.
fn leaf_format_argument(ty: NonNull<SlangReflectionType>) -> Option<i64> {
    let generic = guard::call("spReflectionType_GetGenericContainer", || {
        // SAFETY: `ty` is a live type.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionType_GetGenericContainer(ty.as_ptr())
        }
    });
    let generic = NonNull::new(generic)?.as_ptr();
    let count = guard::call("spReflectionGeneric_GetValueParameterCount", || {
        // SAFETY: `generic` is a non-null generic that Slang keeps for as long
        // as the type.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionGeneric_GetValueParameterCount(generic)
        }
    });
    (0..count).find_map(|index| {
        let parameter = guard::call("spReflectionGeneric_GetValueParameter", || {
            // SAFETY: as above, and `index` is below the count of value
            // parameters that Slang reported for the generic.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionGeneric_GetValueParameter(generic, index)
            }
        });
        let parameter = NonNull::new(parameter)?;
        if variable_name(parameter)? != c"format" {
            return None;
        }
        let parameter = parameter.as_ptr();
        Some(guard::call("spReflectionGeneric_GetConcreteIntVal", || {
            // SAFETY: `parameter` is a value parameter of the live `generic`.
            unsafe {
                #[expect(
                    ffi_unwind_calls,
                    reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                )]
                spReflectionGeneric_GetConcreteIntVal(generic, parameter)
            }
        }))
    })
}

/// Returns what a texture of the resource type `ty` is, whose variable declares no
/// format. The format is the unknown one where [`needs_format`] asks for none.
pub(crate) fn texture_type_of(ty: Type<'_>) -> TextureType {
    let leaf = ty.as_raw().cast::<SlangReflectionType>();
    let binding_type = match ty.resource_access() {
        Ok(ResourceAccess::Read) => SlangBindingType::SLANG_BINDING_TYPE_TEXTURE,
        _ => SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TETURE,
    };
    let result = leaf_result(leaf);
    let declared = if needs_format(binding_type, texel_kind(result)) {
        leaf_format(leaf)
    } else {
        Some(SlangImageFormat::SLANG_IMAGE_FORMAT_unknown)
    };
    texture_type(leaf_shape(leaf), result, declared)
}

/// Returns the format that Slang gives a texture of the live type `ty` whose
/// variable declares none, as [`format_of_type`] does.
fn leaf_format(ty: NonNull<SlangReflectionType>) -> Option<SlangImageFormat> {
    format_of_type(leaf_format_argument(ty), leaf_full_name(ty).as_deref())
}

/// Returns the format that Slang gives a texture whose variable
/// declares none and whose type has the format argument `argument` and the name
/// `name`, or the unknown format when the type gives none either. Returns `None`
/// when the reflection lacks one of the two, so that the format cannot be told.
fn format_of_type(argument: Option<i64>, name: Option<&str>) -> Option<SlangImageFormat> {
    let argument = SlangImageFormat(u32::try_from(argument?).ok()?);
    let name = name.filter(|name| !name.is_empty())?;
    Some(
        if argument == SlangImageFormat::SLANG_IMAGE_FORMAT_unknown {
            normalized_format(name)
        } else {
            argument
        },
    )
}

/// Returns the format that Slang gives a texture of the type `name`
/// that declares none, which it derives from `unorm` or `snorm` elements, or the
/// unknown format for any other elements.
fn normalized_format(name: &str) -> SlangImageFormat {
    let elements = name.split_once('<').map_or("", |(_, elements)| elements);
    let (signed, element) = if let Some(element) = elements.strip_prefix("unorm ") {
        (false, element)
    } else if let Some(element) = elements.strip_prefix("snorm ") {
        (true, element)
    } else {
        return SlangImageFormat::SLANG_IMAGE_FORMAT_unknown;
    };
    let components = element
        .strip_prefix("vector<")
        .and_then(|vector| vector.split_once(',')?.1.split_once('>'))
        .map_or("1", |(components, _)| components.trim());
    match (components, signed) {
        ("1", false) => SlangImageFormat::SLANG_IMAGE_FORMAT_r8,
        ("1", true) => SlangImageFormat::SLANG_IMAGE_FORMAT_r8_snorm,
        ("2", false) => SlangImageFormat::SLANG_IMAGE_FORMAT_rg8,
        ("2", true) => SlangImageFormat::SLANG_IMAGE_FORMAT_rg8_snorm,
        (_, false) => SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8,
        (_, true) => SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8_snorm,
    }
}

/// Returns the scalar type of the elements of the live resource type `ty`, or
/// `None` when it has no result type.
fn leaf_result(ty: NonNull<SlangReflectionType>) -> Option<SlangScalarType> {
    let result = guard::call("spReflectionType_GetResourceResultType", || {
        // SAFETY: `ty` is a live type.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionType_GetResourceResultType(ty.as_ptr())
        }
    });
    let result = NonNull::new(result)?;
    Some(guard::call("spReflectionType_GetScalarType", || {
        // SAFETY: `result` is a non-null type that the live type layout
        // owns.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionType_GetScalarType(result.as_ptr())
        }
    }))
}

/// Returns whether the live type `ty` is a comparison sampler, by its name.
fn leaf_is_comparison_sampler(ty: NonNull<SlangReflectionType>) -> bool {
    let name = guard::call("spReflectionType_GetName", || {
        // SAFETY: `ty` is a live type.
        unsafe {
            #[expect(
                ffi_unwind_calls,
                reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
            )]
            spReflectionType_GetName(ty.as_ptr())
        }
    });
    if name.is_null() {
        return is_comparison_sampler(None);
    }
    // SAFETY: Slang returns a NUL-terminated name that it keeps for as long
    // as the type, which outlives this function.
    is_comparison_sampler(Some(unsafe { CStr::from_ptr(name) }))
}

/// Returns what a texture of the resource shape `shape`, whose elements have
/// the scalar type `result` and whose parameter declares the format
/// `declared`, is.
fn texture_type(
    shape: SlangResourceShape,
    result: Option<SlangScalarType>,
    declared: Option<SlangImageFormat>,
) -> TextureType {
    TextureType {
        dimension: match shape {
            SlangResourceShape::SLANG_TEXTURE_2D => Some(TextureDimension::D2),
            SlangResourceShape::SLANG_TEXTURE_2D_ARRAY => Some(TextureDimension::D2Array),
            SlangResourceShape::SLANG_TEXTURE_3D => Some(TextureDimension::D3),
            SlangResourceShape::SLANG_TEXTURE_CUBE => Some(TextureDimension::Cube),
            SlangResourceShape::SLANG_TEXTURE_CUBE_ARRAY => Some(TextureDimension::CubeArray),
            _ => None,
        },
        kind: texel_kind(result),
        declared,
    }
}

/// Returns the kind of elements of the scalar type `result`, or `None` for a
/// type that no format of this crate gives.
fn texel_kind(result: Option<SlangScalarType>) -> Option<TexelKind> {
    match result {
        Some(
            SlangScalarType::SLANG_SCALAR_TYPE_FLOAT16 | SlangScalarType::SLANG_SCALAR_TYPE_FLOAT32,
        ) => Some(TexelKind::Float),
        Some(SlangScalarType::SLANG_SCALAR_TYPE_UINT32) => Some(TexelKind::Uint),
        Some(SlangScalarType::SLANG_SCALAR_TYPE_INT32) => Some(TexelKind::Sint),
        _ => None,
    }
}

/// Returns whether the format of the texture of a binding range of this type,
/// whose elements have the kind `kind`, has to be that of its parameter, which
/// holds for a texture that a shader writes and for elements that are integers.
fn needs_format(binding_type: SlangBindingType, kind: Option<TexelKind>) -> bool {
    match binding_type {
        SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TETURE => true,
        SlangBindingType::SLANG_BINDING_TYPE_TEXTURE => {
            matches!(kind, Some(TexelKind::Uint | TexelKind::Sint))
        }
        _ => false,
    }
}

/// Returns whether a sampler type of the name `name` is a comparison sampler.
fn is_comparison_sampler(name: Option<&CStr>) -> bool {
    name == Some(c"SamplerComparisonState")
}

/// Returns what a binding range of this type takes, where `texture` describes
/// the texture of a range of textures and `comparison` says whether a range
/// of samplers takes comparison samplers.
fn range_kind(binding_type: SlangBindingType, texture: TextureType, comparison: bool) -> RangeKind {
    match binding_type {
        SlangBindingType::SLANG_BINDING_TYPE_RAW_BUFFER => RangeKind::ReadOnlyBuffer,
        SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_RAW_BUFFER => RangeKind::MutableBuffer,
        SlangBindingType::SLANG_BINDING_TYPE_TYPED_BUFFER
        | SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TYPED_BUFFER => RangeKind::TypedBuffer,
        SlangBindingType::SLANG_BINDING_TYPE_CONSTANT_BUFFER
        | SlangBindingType::SLANG_BINDING_TYPE_PARAMETER_BLOCK => RangeKind::SubObject,
        SlangBindingType::SLANG_BINDING_TYPE_TEXTURE => RangeKind::ReadOnlyTexture(texture),
        SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TETURE => RangeKind::MutableTexture(texture),
        SlangBindingType::SLANG_BINDING_TYPE_SAMPLER => RangeKind::Sampler { comparison },
        SlangBindingType::SLANG_BINDING_TYPE_COMBINED_TEXTURE_SAMPLER => {
            RangeKind::CombinedTextureSampler
        }
        SlangBindingType::SLANG_BINDING_TYPE_RAY_TRACING_ACCELERATION_STRUCTURE => {
            RangeKind::AccelerationStructure
        }
        _ => RangeKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use slang_compiler_sys::{
        SLANG_UNBOUNDED_SIZE, SLANG_UNKNOWN_SIZE, SlangBindingType, SlangImageFormat,
        SlangResourceShape, SlangScalarType,
    };

    use super::{
        Pointee, UniformPlace, elements_in, format_of_type, is_comparison_sampler, needs_format,
        normalized_format, range_kind, texture_type,
    };
    use crate::format::TexelKind;
    use crate::shader_object::{RangeKind, TextureType};
    use crate::texture::TextureDimension;

    const UNDECLARED: SlangImageFormat = SlangImageFormat::SLANG_IMAGE_FORMAT_unknown;

    const PLAIN: TextureType = TextureType {
        dimension: Some(TextureDimension::D2),
        kind: Some(TexelKind::Float),
        declared: Some(UNDECLARED),
    };

    #[test]
    fn a_pointee_has_the_reported_layout_or_that_of_a_vector_when_it_has_no_size() {
        let pointee = |size, alignment| Pointee {
            size: Some(size),
            alignment,
        };
        assert_eq!(Pointee::new(40, 8), pointee(40, 8));
        assert_eq!(Pointee::new(1, 1), pointee(1, 1));
        for (size, alignment) in [(0, 1), (SLANG_UNBOUNDED_SIZE, 4), (4, 0), (4, -1)] {
            assert_eq!(
                Pointee::new(size, alignment),
                pointee(16, 16),
                "{size} {alignment}"
            );
        }
        for alignment in [4, 0] {
            assert_eq!(Pointee::new(SLANG_UNKNOWN_SIZE, alignment).size, None);
        }
    }

    #[test]
    fn a_binding_lies_at_the_strides_of_the_arrays_around_it_innermost_first() {
        let place = |start, arrays: &[_]| UniformPlace {
            start,
            arrays: arrays.to_vec(),
        };
        let one = place(8, &[]);
        assert_eq!([0, 1].map(|element| one.binding(element)), [Some(8), None]);
        let nested = place(8, &[(2, 100), (3, 16)]);
        assert_eq!(
            [0, 2, 3, 5, 6].map(|element| nested.binding(element)),
            [Some(8), Some(40), Some(108), Some(140), None]
        );
        assert_eq!(place(0, &[(0, 16)]).binding(0), None);
        assert_eq!(place(usize::MAX, &[(2, 1)]).binding(1), None);
        assert_eq!(place(0, &[(2, usize::MAX)]).binding(1), None);
    }

    #[test]
    fn elements_in_covers_each_byte_of_an_element_that_the_range_overlaps() {
        assert_eq!(elements_in(&(0..4), 16), [(0, 0..4)]);
        assert_eq!(elements_in(&(36..48), 16), [(32, 4..16)]);
        assert_eq!(elements_in(&(12..20), 16), [(0, 12..16), (16, 0..4)]);
        assert_eq!(elements_in(&(20..160), 16), [(16, 4..16), (32, 0..16)]);
        assert_eq!(elements_in(&(0..4), 0), []);
    }

    #[test]
    fn range_kind_tells_buffers_objects_textures_and_samplers_apart_from_the_rest() {
        let cases = [
            (
                SlangBindingType::SLANG_BINDING_TYPE_RAW_BUFFER,
                RangeKind::ReadOnlyBuffer,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_RAW_BUFFER,
                RangeKind::MutableBuffer,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_TYPED_BUFFER,
                RangeKind::TypedBuffer,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TYPED_BUFFER,
                RangeKind::TypedBuffer,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_CONSTANT_BUFFER,
                RangeKind::SubObject,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_PARAMETER_BLOCK,
                RangeKind::SubObject,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_TEXTURE,
                RangeKind::ReadOnlyTexture(PLAIN),
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TETURE,
                RangeKind::MutableTexture(PLAIN),
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_SAMPLER,
                RangeKind::Sampler { comparison: true },
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_COMBINED_TEXTURE_SAMPLER,
                RangeKind::CombinedTextureSampler,
            ),
            (
                SlangBindingType::SLANG_BINDING_TYPE_RAY_TRACING_ACCELERATION_STRUCTURE,
                RangeKind::AccelerationStructure,
            ),
        ];
        for (binding_type, kind) in cases {
            assert_eq!(
                range_kind(binding_type, PLAIN, true),
                kind,
                "{binding_type:?}"
            );
        }
        for other in [
            SlangBindingType::SLANG_BINDING_TYPE_UNKNOWN,
            SlangBindingType::SLANG_BINDING_TYPE_EXISTENTIAL_VALUE,
            SlangBindingType::SLANG_BINDING_TYPE_PUSH_CONSTANT,
        ] {
            assert_eq!(
                range_kind(other, PLAIN, true),
                RangeKind::Other,
                "{other:?}"
            );
        }
    }

    #[test]
    fn texture_type_has_the_dimension_of_the_shape_and_none_for_a_shape_that_no_texture_has() {
        let dimension = |shape| {
            let float = Some(SlangScalarType::SLANG_SCALAR_TYPE_FLOAT32);
            texture_type(shape, float, Some(UNDECLARED)).dimension
        };
        for (shape, expected) in [
            (SlangResourceShape::SLANG_TEXTURE_2D, TextureDimension::D2),
            (
                SlangResourceShape::SLANG_TEXTURE_2D_ARRAY,
                TextureDimension::D2Array,
            ),
            (SlangResourceShape::SLANG_TEXTURE_3D, TextureDimension::D3),
            (
                SlangResourceShape::SLANG_TEXTURE_CUBE,
                TextureDimension::Cube,
            ),
            (
                SlangResourceShape::SLANG_TEXTURE_CUBE_ARRAY,
                TextureDimension::CubeArray,
            ),
        ] {
            assert_eq!(dimension(shape), Some(expected));
        }
        let flagged = |flag: SlangResourceShape| {
            SlangResourceShape(SlangResourceShape::SLANG_TEXTURE_2D.0 | flag.0)
        };
        for other in [
            SlangResourceShape::SLANG_TEXTURE_1D,
            SlangResourceShape::SLANG_TEXTURE_2D_MULTISAMPLE,
            flagged(SlangResourceShape::SLANG_TEXTURE_FEEDBACK_FLAG),
            flagged(SlangResourceShape::SLANG_TEXTURE_SHADOW_FLAG),
        ] {
            assert_eq!(dimension(other), None, "{other:?}");
        }
    }

    #[test]
    fn texture_type_has_the_kind_of_its_elements_and_the_declared_format() {
        let kind = |scalar| {
            texture_type(
                SlangResourceShape::SLANG_TEXTURE_2D,
                scalar,
                Some(UNDECLARED),
            )
            .kind
        };
        for (scalar, expected) in [
            (SlangScalarType::SLANG_SCALAR_TYPE_FLOAT32, TexelKind::Float),
            (SlangScalarType::SLANG_SCALAR_TYPE_FLOAT16, TexelKind::Float),
            (SlangScalarType::SLANG_SCALAR_TYPE_UINT32, TexelKind::Uint),
            (SlangScalarType::SLANG_SCALAR_TYPE_INT32, TexelKind::Sint),
        ] {
            assert_eq!(kind(Some(scalar)), Some(expected));
        }
        for other in [
            Some(SlangScalarType::SLANG_SCALAR_TYPE_UINT16),
            Some(SlangScalarType::SLANG_SCALAR_TYPE_FLOAT64),
            None,
        ] {
            assert_eq!(kind(other), None, "{other:?}");
        }
        let declared = Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba16f);
        let texture = texture_type(SlangResourceShape::SLANG_TEXTURE_2D, None, declared);
        assert_eq!(texture.declared, declared);
    }

    #[test]
    fn only_a_written_texture_and_one_of_integers_need_the_format_of_the_parameter() {
        let written = SlangBindingType::SLANG_BINDING_TYPE_MUTABLE_TETURE;
        let read = SlangBindingType::SLANG_BINDING_TYPE_TEXTURE;
        let sampler = SlangBindingType::SLANG_BINDING_TYPE_SAMPLER;
        let (float, uint, sint) = (TexelKind::Float, TexelKind::Uint, TexelKind::Sint);
        for (binding_type, kind) in [
            (written, None),
            (written, Some(float)),
            (written, Some(uint)),
            (read, Some(uint)),
            (read, Some(sint)),
        ] {
            assert!(
                needs_format(binding_type, kind),
                "{binding_type:?} {kind:?}"
            );
        }
        for (binding_type, kind) in [(read, None), (read, Some(float)), (sampler, None)] {
            assert!(
                !needs_format(binding_type, kind),
                "{binding_type:?} {kind:?}"
            );
        }
    }

    #[test]
    fn normalized_elements_give_a_format_of_8_bits_for_each_component_and_others_give_none() {
        for (name, expected) in [
            (
                "RWTexture2D<unorm vector<float,4>>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8,
            ),
            (
                "RWTexture3D<unorm vector<float,3>>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8,
            ),
            (
                "RWTexture2DArray<unorm vector<float,2>>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_rg8,
            ),
            (
                "RWTexture2D<unorm float>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_r8,
            ),
            (
                "RWTexture2D<snorm vector<float,4>>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8_snorm,
            ),
            (
                "RWTexture2D<snorm vector<float,2>>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_rg8_snorm,
            ),
            (
                "RWTexture2D<snorm float>",
                SlangImageFormat::SLANG_IMAGE_FORMAT_r8_snorm,
            ),
            ("RWTexture2D<vector<float,4>>", UNDECLARED),
            ("RWTexture2D<float>", UNDECLARED),
            ("", UNDECLARED),
        ] {
            assert_eq!(normalized_format(name), expected, "{name}");
        }
    }

    #[test]
    fn a_format_argument_counts_before_the_elements_and_a_missing_answer_gives_none() {
        let rgba8 = SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8;
        let r16f = SlangImageFormat::SLANG_IMAGE_FORMAT_r16f;
        let (float, unorm) = ("RWTexture2D<float>", "RWTexture2D<unorm vector<float,4>>");
        for (argument, name, expected) in [
            (Some(0), Some(float), Some(UNDECLARED)),
            (Some(0), Some(unorm), Some(rgba8)),
            (Some(i64::from(r16f.0)), Some(float), Some(r16f)),
            (Some(i64::from(r16f.0)), Some(unorm), Some(r16f)),
            (None, Some(float), None),
            (Some(0), None, None),
            (Some(0), Some(""), None),
            (Some(-1), Some(float), None),
        ] {
            assert_eq!(
                format_of_type(argument, name),
                expected,
                "{argument:?} {name:?}"
            );
        }
    }

    #[test]
    fn only_a_sampler_comparison_state_is_a_comparison_sampler() {
        assert!(is_comparison_sampler(Some(c"SamplerComparisonState")));
        assert!(!is_comparison_sampler(Some(c"SamplerState")));
        assert!(!is_comparison_sampler(None));
    }

    #[cfg(not(miri))]
    mod ffi {
        use std::ops::Range;

        use slang_compiler::reflection::VariableLayout;
        use slang_compiler::{CompileTarget, Component, GlobalSession, Session, Target};

        use crate::lookup::{AddressAt, ElementLayout, Held};

        /// Returns the first address in the bytes `range` of the global parameters
        /// that `declaration` declares, for the target `target`.
        fn address_in(
            target: CompileTarget,
            declaration: &str,
            range: Range<usize>,
        ) -> Option<AddressAt> {
            with_globals(target, declaration, |layout| layout.address_in(range))
        }

        /// Returns what `read` gives for the layout of the global parameters that
        /// `declaration` declares, for the target `target`.
        fn with_globals<T>(
            target: CompileTarget,
            declaration: &str,
            read: impl FnOnce(ElementLayout) -> T,
        ) -> T {
            let global = GlobalSession::new().expect("Slang creates a global session");
            let session = Session::builder(&global)
                .target(Target::new(target))
                .build()
                .expect("Slang creates a session");
            let source = format!(
                "{declaration}\n[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() {{}}"
            );
            let module = session
                .load_module_from_source("kernel", "kernel.slang", &source)
                .expect("the source compiles")
                .into_value();
            let entry_point = module.entry_point("computeMain").expect("it exists");
            let program = session
                .compose(&[
                    Component::Module(&module),
                    Component::EntryPoint(&entry_point),
                ])
                .and_then(|program| program.into_value().link())
                .expect("the program links")
                .into_value();
            let index = session.target_index(0).expect("one target");
            let globals = program
                .layout(index)
                .expect("a layout")
                .into_value()
                .global_params_var_layout()
                .and_then(VariableLayout::type_layout)
                .expect("the global parameters");
            let globals = globals.element_type_layout().unwrap_or(globals);
            // SAFETY: the program owns the layout and outlives the value.
            let layout = unsafe { ElementLayout::new(globals.as_raw().cast()) };
            read(layout)
        }

        #[test]
        fn a_path_to_an_offset_past_the_largest_number_names_no_inherited_field() {
            const LARGE: &str = "struct Near { uint pad[0x20000000]; uint last; }; uniform uint pad[0x30000000]; uniform Near near;";
            for target in [CompileTarget::ShaderHostCallable, CompileTarget::CudaSource] {
                with_globals(target, LARGE, |layout| {
                    let near = layout.find_path("near").expect("its offset fits");
                    assert_eq!(near.uniform_offset(), 0xC000_0000);
                    assert_eq!(layout.find_path("near.last"), None);
                    assert_eq!(layout.inherited_path("near.last"), None);
                    assert_eq!(layout.inherited_path("near.missing"), None);
                });
            }
        }

        const HIDDEN: Option<AddressAt> = Some(AddressAt {
            offset: 0,
            held: Held::Undescribed,
            in_array: false,
        });

        #[test]
        fn a_structure_without_fields_that_has_a_size_counts_as_an_address() {
            const VIEW: &str = "uniform TensorView<float> view; uniform float2 after;";
            for target in [CompileTarget::CudaSource, CompileTarget::Ptx] {
                assert_eq!(address_in(target, VIEW, 0..8), HIDDEN, "{target:?}");
                assert_eq!(address_in(target, VIEW, 48..64), HIDDEN, "{target:?}");
                assert_eq!(address_in(target, VIEW, 56..64), None, "{target:?}");
                let held =
                    "struct Held { float2 before; TensorView<float> view; }; uniform Held held;";
                let at = address_in(target, held, 0..64).map(|address| address.offset);
                assert_eq!(at, Some(8), "{target:?}");
            }
        }

        #[test]
        fn an_empty_structure_of_the_shader_counts_as_no_address() {
            const EMPTY: &str =
                "struct Empty {}; struct Held { Empty empty; float2 number; }; uniform Held held;";
            for target in [
                CompileTarget::ShaderHostCallable,
                CompileTarget::CudaSource,
                CompileTarget::Ptx,
                CompileTarget::Spirv,
            ] {
                assert_eq!(address_in(target, EMPTY, 0..16), None, "{target:?}");
            }
        }
    }
}

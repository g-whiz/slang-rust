use std::collections::HashSet;

use proc_macro2::{Ident, Literal, TokenStream};
use quote::{format_ident, quote};
use slango::__private::{
    ElementType, Field, FieldType, HandleType, ParameterKind, Pointee, Scalar, Shape, Structure,
    UniformStructure, ValueType, pointee, slang_handle_type, slang_value_type,
};

use super::handles::handle_type;
use super::types::{GENERATE, Inputs, Owner, scalar_type, struct_type, unsupported, value_type};
use super::{has_no_argument, inside};
use crate::error::{Error, ErrorKind, Result};
use crate::names::{NAME, Scope, snake_case, upper_camel_case};
pub(super) use declared::Declared;

mod declared;

/// The parameter through which the generator reaches a structure, which an
/// error names.
#[derive(Clone, Copy, Debug)]
struct Use<'a> {
    owner: Owner<'a>,
    parameter: &'a str,
}

/// A field of a structure, with its Slang name and its Rust type.
#[derive(Debug)]
struct Member<'a> {
    name: &'a str,
    ty: TokenStream,
    kind: MemberKind<'a>,
}

impl<'a> Member<'a> {
    fn value(name: &'a str, value: &'a ValueType) -> Self {
        Self {
            name,
            ty: value_type(value),
            kind: MemberKind::Value(value),
        }
    }

    fn structure(name: &'a str, structure: &'a str) -> Result<Self> {
        Ok(Self {
            name,
            ty: struct_type(structure)?,
            kind: MemberKind::Structure(structure),
        })
    }

    /// Returns the expression of the field with zero in every scalar, or
    /// `None` for a handle, because zeros name no descriptor.
    fn zero(&self) -> Option<TokenStream> {
        match self.kind {
            MemberKind::Value(value) => Some(zero(value.scalar, &value.shape)),
            MemberKind::Structure(_) => Some(quote!(::core::default::Default::default())),
            MemberKind::Handle => None,
        }
    }
}

/// What a field of a structure holds.
#[derive(Clone, Copy, Debug)]
enum MemberKind<'a> {
    Value(&'a ValueType),
    /// The structure of this Slang name.
    Structure(&'a str),
    /// A descriptor handle.
    Handle,
}

/// The layout of a structure in a structured buffer on one backend of
/// `slango`, with one entry in `fields` for each member of its definition,
/// in the same order.
#[derive(Debug)]
struct Layout<'a> {
    structure: &'a Structure,
    fields: Vec<Placed>,
    tail: u64,
    /// The elements of the buffers that the handles of the module name.
    pointees: &'a [Pointee],
}

/// The layouts of a structure in a structured buffer on both backends of
/// `slango`: the std430 layout of the backend wgpu and the packed layout of
/// the backend rhi.
#[derive(Debug)]
struct Layouts<'a> {
    wgpu: Layout<'a>,
    rhi: Layout<'a>,
}

/// The backends of `slango`, each with the helper macro of `slango` that
/// keeps the items of that backend.
#[derive(Clone, Copy, Debug)]
enum Backend {
    Wgpu,
    Rhi,
}

impl Backend {
    /// Returns the path of the helper macro of `slango` that keeps the
    /// items of the backend.
    fn helper(self) -> TokenStream {
        match self {
            Self::Wgpu => quote!(::slango::__private::wgpu_only!),
            Self::Rhi => quote!(::slango::__private::rhi_only!),
        }
    }

    /// Returns the text that names the layout of a structure on the
    /// backend in the documentation of a generated struct.
    fn layout_description(self) -> &'static str {
        match self {
            Self::Wgpu => {
                "the std430 layout that Slang gives it in a structured buffer for slango with the feature `wgpu`"
            }
            Self::Rhi => {
                "the packed layout that Slang gives it in a structured buffer for slango with the feature `rhi`"
            }
        }
    }
}

/// A field of a structure in a structured buffer, with the padding before
/// it.
#[derive(Debug)]
struct Placed {
    padding: u64,
    offset: u64,
    content: Content,
}

/// What a field of a structure in a structured buffer holds.
#[derive(Clone, Debug)]
enum Content {
    Value { scalar: Scalar, packed: Packed },
    Structure { size: u64 },
    Handle,
}

/// What a field of a structure in a structured buffer holds in the layout of
/// one backend, with its size in bytes there.
#[derive(Debug)]
struct Held {
    content: Content,
    size: u64,
}

/// A field of a structure in a structured buffer, with what
/// the field holds in the layout of each backend.
#[derive(Debug)]
struct FieldShape<'a> {
    member: Member<'a>,
    wgpu: Held,
    rhi: Held,
}

/// A plain value whose elements follow each other with no gap, which a Rust
/// array of the same scalars lays out alike, with its size in bytes.
#[derive(Clone, Debug)]
struct Packed {
    shape: PackedShape,
    size: u64,
}

/// The shape of a [`Packed`] value.
#[derive(Clone, Debug)]
enum PackedShape {
    Scalar,
    Array { length: u64, element: Box<Packed> },
}

/// The size in bytes of each scalar that a generated struct supports.
const SCALAR_SIZE: u64 = 4;

/// The name that Slang gives the field of a structure that holds what the
/// structure inherits.
const BASE_FIELD: &str = "$base";

/// The size in bytes of a descriptor handle in GPU memory.
const HANDLE_SIZE: u64 = 8;

/// A Slang structure for which the generator emits a struct, with the
/// layouts of a structured buffer when it is the element of one or a field
/// of such an element.
#[derive(Debug)]
struct Definition<'a> {
    name: &'a str,
    first: Use<'a>,
    members: Vec<Member<'a>>,
    layouts: Option<Layouts<'a>>,
}

/// The structures that the parameters of a module hold, each once under its
/// Slang name, in the order in which the parameters first reach them.
#[derive(Debug)]
pub(super) struct Structures<'a> {
    /// The elements of the buffers that the handles of the module name.
    pointees: &'a [Pointee],
    /// The positions in `pointees` of the elements whose structures are
    /// recorded, so that each is read once, however many handles name it.
    recorded: HashSet<usize>,
    definitions: Vec<Definition<'a>>,
}

/// What becomes of a buffer inside a structure among the plain values that
/// holds more than plain values and descriptor handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MixedBuffer {
    /// The structure is unsupported.
    Refused,
    /// The struct of the structure has no field for the buffer.
    LeftOut,
}

impl<'a> Structures<'a> {
    fn new(pointees: &'a [Pointee]) -> Self {
        Self {
            pointees,
            recorded: HashSet::new(),
            definitions: Vec::new(),
        }
    }

    /// Collects every structure that a buffer element or a plain value
    /// holds, and reports the first one that the generator does not
    /// support or that differs from another structure of the same name.
    pub(super) fn collect(all: &[Inputs<'a>], pointees: &'a [Pointee]) -> Result<Self> {
        let mut structures = Self::new(pointees);
        for inputs in all {
            for parameter in &inputs.parameters {
                let at = Use {
                    owner: inputs.owner,
                    parameter: &parameter.path,
                };
                match &parameter.kind {
                    ParameterKind::Buffer {
                        element, packed, ..
                    } => structures.buffer(element, packed.as_ref(), at)?,
                    ParameterKind::Handle(handle) => structures.handle(handle, at)?,
                    ParameterKind::Value(_)
                    | ParameterKind::Texture { .. }
                    | ParameterKind::Sampler { .. }
                    | ParameterKind::AccelerationStructure { .. }
                    | ParameterKind::UnusedCooperativeMatrix => {}
                }
            }
            for structure in &inputs.structures {
                structures.uniform(inputs, structure, MixedBuffer::Refused)?;
            }
        }
        Ok(structures)
    }

    /// Records the structures in the elements of a structured buffer, with
    /// the packed layout of the structure that an element is.
    fn buffer(
        &mut self,
        element: &'a ElementType,
        packed: Option<&'a Structure>,
        at: Use<'a>,
    ) -> Result<()> {
        let structure = match element {
            ElementType::Structure(structure) => structure,
            ElementType::Handle(handle) => return self.handle(handle, at),
            ElementType::Plain { .. } | ElementType::OtherPlain { .. } | ElementType::Composite => {
                return Ok(());
            }
        };
        if structure.size == 0 {
            return Err(unsupported(
                at.owner,
                at.parameter,
                &format!(
                    "it is a structured buffer of the structure `{}`, whose size is 0 bytes",
                    structure.name
                ),
            ));
        }
        let Some(packed) = packed else {
            return Err(unsupported(
                at.owner,
                at.parameter,
                &format!(
                    "Slang reports no packed layout of the structure `{}`",
                    structure.name
                ),
            ));
        };
        self.element(structure, packed, at)
    }

    /// Records the structures in the elements of the structured buffer that a
    /// descriptor handle names, if it names one.
    fn handle(&mut self, handle: &'a HandleType, at: Use<'a>) -> Result<()> {
        match handle {
            HandleType::Buffer { pointee: index, .. } => {
                let Pointee { element, packed } = pointee(self.pointees, *index);
                if !self.recorded.insert(*index) {
                    return Ok(());
                }
                self.buffer(element, packed.as_ref(), at)
            }
            HandleType::Texture
            | HandleType::Sampler
            | HandleType::AccelerationStructure
            | HandleType::Other { .. } => Ok(()),
        }
    }

    /// Records the structure that is the element of a structured buffer,
    /// or a field of one, with its layout on the backend wgpu, `structure`,
    /// and on the backend rhi, `packed`, and every structure that it holds.
    fn element(
        &mut self,
        structure: &'a Structure,
        packed: &'a Structure,
        at: Use<'a>,
    ) -> Result<()> {
        let same_fields = packed.name == structure.name
            && packed.fields.len() == structure.fields.len()
            && packed
                .fields
                .iter()
                .zip(&structure.fields)
                .all(|(left, right)| left.name == right.name);
        if !same_fields {
            return Err(unsupported(
                at.owner,
                at.parameter,
                &format!(
                    "Slang gives the structure `{}` other fields in the packed layout",
                    structure.name
                ),
            ));
        }
        let mut members = Vec::with_capacity(structure.fields.len());
        let mut wgpu = Vec::with_capacity(structure.fields.len());
        let mut rhi = Vec::with_capacity(structure.fields.len());
        for (field, packed_field) in structure.fields.iter().zip(&packed.fields) {
            let FieldShape {
                member,
                wgpu: on_wgpu,
                rhi: on_rhi,
            } = self.field_shape(structure, field, packed_field, at)?;
            members.push(member);
            wgpu.push(on_wgpu);
            rhi.push(on_rhi);
        }
        let layouts = Layouts {
            wgpu: place(structure, wgpu, at, self.pointees)?,
            rhi: place(packed, rhi, at, self.pointees)?,
        };
        self.define(Definition {
            name: &structure.name,
            first: at,
            members,
            layouts: Some(layouts),
        })
    }

    /// Returns the member for a field of a structure in a structured
    /// buffer and what it holds on each backend, from the field of the
    /// layout of the backend wgpu, `field`, and the field of the packed
    /// layout, `packed`, and records the structure that the field holds, if
    /// any.
    fn field_shape(
        &mut self,
        structure: &Structure,
        field: &'a Field,
        packed: &'a Field,
        at: Use<'a>,
    ) -> Result<FieldShape<'a>> {
        match (&field.ty, &packed.ty) {
            (FieldType::Value(value), FieldType::Value(packed_value)) => {
                let shape = |value: &ValueType| {
                    self::packed(value).map_err(|what| field_error(structure, field, at, &what))
                };
                let on_wgpu = shape(value)?;
                let on_rhi = shape(packed_value)?;
                if on_rhi.size != on_wgpu.size
                    || value_type(packed_value).to_string() != value_type(value).to_string()
                {
                    return Err(field_error(
                        structure,
                        field,
                        at,
                        "of another type or size in the packed layout",
                    ));
                }
                Ok(FieldShape {
                    member: Member::value(&field.name, value),
                    wgpu: Held {
                        size: on_wgpu.size,
                        content: Content::Value {
                            scalar: value.scalar,
                            packed: on_wgpu,
                        },
                    },
                    rhi: Held {
                        size: on_rhi.size,
                        content: Content::Value {
                            scalar: value.scalar,
                            packed: on_rhi,
                        },
                    },
                })
            }
            (FieldType::Structure(inner), FieldType::Structure(packed_inner)) => {
                self.element(inner, packed_inner, at)?;
                Ok(FieldShape {
                    member: Member::structure(&field.name, &inner.name)?,
                    wgpu: Held {
                        content: Content::Structure { size: inner.size },
                        size: inner.size,
                    },
                    rhi: Held {
                        content: Content::Structure {
                            size: packed_inner.size,
                        },
                        size: packed_inner.size,
                    },
                })
            }
            (FieldType::Handle(handle), FieldType::Handle(packed_handle)) => {
                self.handle_shape(structure, field, (handle, packed_handle), at)
            }
            (FieldType::Other { name }, _) => Err(field_error(
                structure,
                field,
                at,
                &format!("of the type `{name}`"),
            )),
            _ => Err(field_error(
                structure,
                field,
                at,
                "of another type in the packed layout",
            )),
        }
    }

    /// Returns the member for a descriptor handle in a structure in a
    /// structured buffer, `handle` in the layout of the backend wgpu and
    /// `packed_handle` in the packed layout, and records the structures that
    /// it names.
    fn handle_shape(
        &mut self,
        structure: &Structure,
        field: &'a Field,
        (handle, packed_handle): (&'a HandleType, &'a HandleType),
        at: Use<'a>,
    ) -> Result<FieldShape<'a>> {
        let name = slang_handle_type(handle, self.pointees);
        if name != slang_handle_type(packed_handle, self.pointees) {
            return Err(field_error(
                structure,
                field,
                at,
                "a descriptor handle of another type in the packed layout",
            ));
        }
        let ty = handle_type(handle, self.pointees).map_err(|refusal| {
            refusal.into_error(|text| {
                unsupported(
                    at.owner,
                    at.parameter,
                    &format!(
                        "the field `{}` of the structure `{}` is {text}",
                        field.name, structure.name
                    ),
                )
            })
        })?;
        self.handle(handle, at)?;
        let held = || Held {
            content: Content::Handle,
            size: HANDLE_SIZE,
        };
        Ok(FieldShape {
            member: Member {
                name: &field.name,
                ty,
                kind: MemberKind::Handle,
            },
            wgpu: held(),
            rhi: held(),
        })
    }

    /// Records a structure among the plain values of `inputs` with a member
    /// for each value, each descriptor handle, and each structure directly
    /// inside it.
    ///
    /// A buffer inside it that holds only plain values and descriptor handles
    /// is a structure of `inputs` too. Any other buffer inside it gives no
    /// member through which the arguments could reach what the buffer holds, so
    /// a parameter in one that needs an argument is unsupported, unless `mixed`
    /// leaves the buffer out.
    fn uniform(
        &mut self,
        inputs: &Inputs<'a>,
        structure: &'a UniformStructure,
        mixed: MixedBuffer,
    ) -> Result<()> {
        let prefix = format!("{}.", structure.path);
        let is_unreachable = |path: &str| {
            mixed == MixedBuffer::Refused
                && path
                    .strip_prefix(prefix.as_str())
                    .and_then(|rest| rest.split_once('.'))
                    .is_some_and(|(name, _)| {
                        !inputs
                            .structures
                            .iter()
                            .any(|inner| inner.path.strip_prefix(prefix.as_str()) == Some(name))
                    })
        };
        let refuse = |path: &str, what: &str, moved: &str| {
            unsupported(
                inputs.owner,
                path,
                &format!(
                    "it is {what} inside the structure `{}`, which a generated struct does not hold, so declare {moved} outside the structure",
                    structure.name
                ),
            )
        };
        let mut children = Vec::new();
        let mut unreachable = None;
        for (position, parameter) in inputs.parameters.iter().enumerate() {
            let path = &parameter.path;
            let member = child(path, &structure.path);
            if has_no_argument(parameter) || (member.is_none() && !is_unreachable(path)) {
                continue;
            }
            let (ty, kind) = match &parameter.kind {
                ParameterKind::Value(value) => (value_type(value), MemberKind::Value(value)),
                ParameterKind::Handle(handle) => {
                    let ty = handle_type(handle, self.pointees).map_err(|refusal| {
                        refusal.into_error(|text| {
                            unsupported(inputs.owner, path, &format!("it is {text}"))
                        })
                    })?;
                    (ty, MemberKind::Handle)
                }
                ParameterKind::Buffer { .. }
                | ParameterKind::Texture { .. }
                | ParameterKind::Sampler { .. }
                | ParameterKind::AccelerationStructure { .. }
                | ParameterKind::UnusedCooperativeMatrix => {
                    return Err(refuse(path, "a resource", "it"));
                }
            };
            match member {
                Some(name) => children.push((position, Member { name, ty, kind })),
                None => unreachable = unreachable.or(Some(path)),
            }
        }
        if let Some(path) = unreachable {
            return Err(refuse(
                path,
                "in a buffer that holds more than plain values",
                "the buffer",
            ));
        }
        for inner in &inputs.structures {
            let Some(name) = child(&inner.path, &structure.path) else {
                continue;
            };
            let inner_prefix = format!("{}.", inner.path);
            let position = inputs
                .parameters
                .iter()
                .position(|parameter| parameter.path.starts_with(&inner_prefix))
                .unwrap_or(usize::MAX);
            children.push((position, Member::structure(name, &inner.name)?));
        }
        children.sort_by_key(|(position, _)| *position);
        self.define(Definition {
            name: &structure.name,
            first: Use {
                owner: inputs.owner,
                parameter: &structure.path,
            },
            members: children.into_iter().map(|(_, member)| member).collect(),
            layouts: None,
        })
    }

    /// Records a structure, or checks it against the structure of the same
    /// name that is already recorded and adds its layout when the recorded
    /// one has none.
    ///
    /// A structure that inherits from another one is unsupported.
    fn define(&mut self, definition: Definition<'a>) -> Result<()> {
        if definition
            .members
            .iter()
            .any(|member| member.name == BASE_FIELD)
        {
            return Err(unsupported(
                definition.first.owner,
                definition.first.parameter,
                &format!(
                    "the structure `{}` inherits from another structure, and such a structure has no generated struct",
                    definition.name
                ),
            ));
        }
        let Some(existing) = self
            .definitions
            .iter_mut()
            .find(|existing| existing.name == definition.name)
        else {
            self.definitions.push(definition);
            return Ok(());
        };
        if !existing.agrees_with(&definition) {
            let name = definition.name;
            let rust_name = upper_camel_case(name);
            let Use { owner, parameter } = existing.first;
            let Use {
                owner: other_owner,
                parameter: other_parameter,
            } = definition.first;
            return Err(Error::new(ErrorKind::NameConflict, NAME).with_detail(format!(
                "the structure `{name}` of the parameter `{parameter}` of {owner} and the structure `{name}` of the parameter `{other_parameter}` of {other_owner} are different structures that both become the Rust name `{rust_name}`"
            )));
        }
        if existing.layouts.is_none() {
            existing.layouts = definition.layouts;
        }
        Ok(())
    }

    /// Returns the items of every structure, and of each structure of
    /// `declared` that gets a struct, each under the Rust name of its Slang
    /// name, which it takes in `types`.
    ///
    /// No error comes from a structure of `declared`, because no generated item
    /// needs its struct and the shader must still compile. A structure that is
    /// an element only there therefore keeps the form of a plain value when the
    /// form of an element fails, such as when one of its fields has the name of
    /// a padding field.
    pub(super) fn items(&self, declared: &Declared<'a>, types: &mut Scope) -> Result<TokenStream> {
        let named = self
            .definitions
            .iter()
            .map(|definition| Ok((definition, definition.take_name(types)?)))
            .collect::<Result<Vec<_>>>()?;
        let optional = declared.structs(&named, types);
        let mut items = Vec::with_capacity(named.len() + optional.len());
        for (definition, name) in &named {
            let element = optional
                .iter()
                .find(|(other, _)| other.name == definition.name)
                .filter(|(other, _)| definition.layouts.is_none() && other.layouts.is_some());
            items.push(match element {
                Some((_, element)) => element.clone(),
                None => definition.items(name, self.contents(definition))?,
            });
        }
        items.extend(
            optional
                .into_iter()
                .filter(|(definition, _)| {
                    named.iter().all(|(other, _)| other.name != definition.name)
                })
                .map(|(_, items)| items),
        );
        Ok(quote!(#(#items)*))
    }

    fn contents(&self, definition: &Definition<'_>) -> Contents {
        Contents {
            float: self.holds(
                definition,
                &|kind| matches!(kind, MemberKind::Value(value) if value.scalar == Scalar::Float32),
            ),
            handle: self.holds(definition, &|kind| matches!(kind, MemberKind::Handle)),
        }
    }

    /// Returns whether a structure holds a scalar or a handle for which
    /// `matches` returns `true`, in a field of its own or of a structure inside
    /// it.
    fn holds(
        &self,
        definition: &Definition<'_>,
        matches: &impl Fn(MemberKind<'_>) -> bool,
    ) -> bool {
        definition.members.iter().any(|member| match member.kind {
            MemberKind::Structure(name) => self
                .definitions
                .iter()
                .find(|inner| inner.name == name)
                .is_none_or(|inner| self.holds(inner, matches)),
            kind @ (MemberKind::Value(_) | MemberKind::Handle) => matches(kind),
        })
    }
}

/// What a structure holds at any depth that decides the items of its struct.
#[derive(Clone, Copy, Debug)]
struct Contents {
    /// An `f32`, which has no total equality.
    float: bool,
    /// A descriptor handle, whose value in Rust also names the resource table
    /// that issued it. Such a struct therefore differs from its layout in GPU
    /// memory, has no value of zeros, and exists on the backend rhi only.
    handle: bool,
}

impl Definition<'_> {
    /// Takes the Rust name of the Slang name in `types`.
    fn take_name(&self, types: &mut Scope) -> Result<Ident> {
        types.take(
            upper_camel_case(self.name),
            format!("the structure `{}`", self.name),
        )
    }

    /// Returns whether `other`, a structure of the same name, has the same
    /// members and, where both have layouts, the same layouts.
    fn agrees_with(&self, other: &Definition<'_>) -> bool {
        let same_members = self.members.len() == other.members.len()
            && self
                .members
                .iter()
                .zip(&other.members)
                .all(|(left, right)| {
                    left.name == right.name && left.ty.to_string() == right.ty.to_string()
                });
        let same_layout = match (&self.layouts, &other.layouts) {
            (Some(left), Some(right)) => {
                left.wgpu.structure == right.wgpu.structure
                    && left.rhi.structure == right.rhi.structure
            }
            _ => true,
        };
        same_members && same_layout
    }

    fn items(&self, name: &Ident, contents: Contents) -> Result<TokenStream> {
        let total = (!contents.float).then(|| quote!(, Eq, Hash));
        let default = (!contents.handle).then(|| self.default_impl(name));
        let mut scope = Scope::default();
        let fields = self
            .members
            .iter()
            .map(|member| {
                scope.take(
                    snake_case(member.name),
                    format!(
                        "the field `{}` of the structure `{}`",
                        member.name, self.name
                    ),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        match &self.layouts {
            None => {
                let items = self.uniform_items(name, &fields, total.as_ref(), contents);
                if contents.handle {
                    let rhi_only = Backend::Rhi.helper();
                    return Ok(quote!(#rhi_only { #items }));
                }
                Ok(quote!(#items #default))
            }
            Some(Layouts { wgpu, rhi }) => {
                let names = Names {
                    structure: name,
                    fields: &fields,
                };
                let total = total.as_ref();
                let rhi_only = Backend::Rhi.helper();
                if contents.handle {
                    let items = self.handle_items(names, total, rhi, &mut scope)?;
                    return Ok(quote!(#rhi_only { #items }));
                }
                let on_wgpu =
                    self.element_items(names, total, wgpu, Backend::Wgpu, &mut scope.clone())?;
                let on_rhi = self.element_items(names, total, rhi, Backend::Rhi, &mut scope)?;
                let wgpu_only = Backend::Wgpu.helper();
                Ok(quote! {
                    #wgpu_only {
                        #on_wgpu
                    }

                    #rhi_only {
                        #on_rhi
                    }

                    #default
                })
            }
        }
    }

    fn field_declarations(&self, fields: &[Ident]) -> Vec<TokenStream> {
        fields
            .iter()
            .zip(&self.members)
            .map(|(field, member)| {
                let doc = format!(" The field `{}` of the Slang structure.", member.name);
                let ty = &member.ty;
                quote! {
                    #[doc = #doc]
                    pub #field: #ty,
                }
            })
            .collect()
    }

    /// Returns the implementation of `Default`, which is written out because
    /// the standard library has none for an array of more than 32 elements.
    fn default_impl(&self, name: &Ident) -> TokenStream {
        let zeroes = self.members.iter().filter_map(Member::zero);
        quote! {
            impl ::core::default::Default for #name {
                /// Returns the structure with zero in every number and
                /// `false` in every `bool`.
                fn default() -> Self {
                    Self::new(#(#zeroes),*)
                }
            }
        }
    }

    fn uniform_items(
        &self,
        name: &Ident,
        fields: &[Ident],
        total: Option<&TokenStream>,
        contents: Contents,
    ) -> TokenStream {
        let create = if contents.handle {
            quote! {
                /// The structure holds a descriptor handle, a value that names a
                /// buffer, a texture, a sampler, or an acceleration structure.
                /// The struct has no default value, because only a
                /// [`slango::ResourceTable`] issues handles.
                ///
                /// Create a value with [`Self::new`]. A struct
            }
        } else {
            quote! {
                /// Create a value with [`Self::new`], or change the fields of the
                /// value of [`Default`](::core::default::Default). A struct
            }
        };
        let declarations = self.field_declarations(fields);
        let types = self.members.iter().map(|member| &member.ty);
        let expect = many_arguments(fields.len());
        let doc = format!(
            " The Slang structure `{}`, which {} takes as a plain value.",
            self.name,
            self.first.owner.taker()
        );
        quote! {
            #[doc = #doc]
            ///
            /// A dispatch sets each field of the value by its path, so the
            /// struct has no padding.
            ///
            #create
            /// expression stops compiling when a structured buffer of the
            /// shader takes the structure as its element, because the struct
            /// then has private fields.
            #[derive(Clone, Copy, Debug, PartialEq #total)]
            pub struct #name {
                #(#declarations)*
            }

            impl #name {
                /// Returns the structure with the given fields.
                #[must_use]
                #expect
                pub const fn new(#(#fields: #types),*) -> Self {
                    Self { #(#fields),* }
                }
            }
        }
    }

    fn element_items(
        &self,
        names: Names<'_>,
        total: Option<&TokenStream>,
        layout: &Layout<'_>,
        backend: Backend,
        scope: &mut Scope,
    ) -> Result<TokenStream> {
        let Names {
            structure: name,
            fields,
        } = names;
        let mut parts = Parts::default();
        let declarations = self.field_declarations(fields);
        let placed_fields = fields
            .iter()
            .zip(declarations)
            .zip(&self.members)
            .zip(&layout.fields);
        for (((field, declaration), member), placed) in placed_fields {
            parts.padding(placed.padding, self.name, scope)?;
            parts.assert_offset(name, field, placed);
            parts.field(field, declaration, placed, &member.ty);
        }
        parts.padding(layout.tail, self.name, scope)?;
        let padded = parts.paddings > 0;
        if !padded {
            parts.seal(self.name, scope)?;
        }
        let Parts {
            declarations,
            zeroes,
            assertions,
            writes,
            reads,
            ..
        } = parts;
        let types = self.members.iter().map(|member| &member.ty);
        let expect = many_arguments(fields.len());
        let slang_name = self.name;
        let size = Literal::u64_unsuffixed(layout.structure.size);
        let implementation = struct_element(name, layout, &writes, &reads, None)?;
        let doc = format!(
            " The Slang structure `{slang_name}`, with {}, a buffer in GPU memory that holds an array of elements of one type.",
            backend.layout_description()
        );
        let size_message = format!(
            "the size of the struct `{slang_name}` differs from the stride that Slang gives the structure"
        );
        let private = if padded {
            " Each public field holds the field of the same name at the offset that Slang gives it, and private fields hold the padding, so a value is created with [`Self::new`] or [`Default`](::core::default::Default). A [`slango::Buffer`] of the struct binds to a structured buffer of the structure."
        } else {
            " Each public field holds the field of the same name at the offset that Slang gives it. The layout has no padding, and a private field of zero size rules out a struct expression, so a value is created with [`Self::new`] or [`Default`](::core::default::Default), as in a layout with padding. A [`slango::Buffer`] of the struct binds to a structured buffer of the structure."
        };
        let new_doc = if padded {
            " Returns the structure with the given fields and zero in every byte of padding."
        } else {
            " Returns the structure with the given fields."
        };
        Ok(quote! {
            #[doc = #doc]
            ///
            #[doc = #private]
            #[repr(C)]
            #[derive(Clone, Copy, Debug, PartialEq #total)]
            pub struct #name {
                #(#declarations)*
            }

            impl #name {
                #[doc = #new_doc]
                #[must_use]
                #expect
                pub const fn new(#(#fields: #types),*) -> Self {
                    Self {
                        #(#fields,)*
                        #(#zeroes)*
                    }
                }
            }

            const _: () = {
                ::core::assert!(::core::mem::size_of::<#name>() == #size, #size_message);
                #(#assertions)*
            };

            #implementation
        })
    }

    /// Returns the items of a structure in a structured buffer that holds a
    /// descriptor handle.
    ///
    /// A handle in Rust also names its resource table, so the fields of the
    /// struct have offsets of their own, and only the implementation of the
    /// hidden trait knows the layout in GPU memory. The private field of zero
    /// size rules out a struct expression, as for every other element.
    fn handle_items(
        &self,
        names: Names<'_>,
        total: Option<&TokenStream>,
        layout: &Layout<'_>,
        scope: &mut Scope,
    ) -> Result<TokenStream> {
        let Names {
            structure: name,
            fields,
        } = names;
        let mut parts = Parts::default();
        let mut handles = Vec::new();
        let declarations = self.field_declarations(fields);
        let placed_fields = fields
            .iter()
            .zip(declarations)
            .zip(&self.members)
            .zip(&layout.fields);
        for (((field, declaration), member), placed) in placed_fields {
            parts.gap(placed.padding);
            parts.field(field, declaration, placed, &member.ty);
            handles.extend(handles_of(field, placed));
        }
        parts.gap(layout.tail);
        parts.seal(self.name, scope)?;
        let Parts {
            declarations,
            zeroes,
            writes,
            reads,
            ..
        } = parts;
        let types = self.members.iter().map(|member| &member.ty);
        let expect = many_arguments(fields.len());
        let implementation = struct_element(name, layout, &writes, &reads, Some(&handles))?;
        let doc = format!(
            " The Slang structure `{}` as the element of a structured buffer, a buffer in GPU memory that holds an array of elements of one type.",
            self.name
        );
        Ok(quote! {
            #[doc = #doc]
            ///
            /// The structure holds a descriptor handle, a value that names a
            /// buffer, a texture, a sampler, or an acceleration structure. The
            /// struct has no default value, because only a
            /// [`slango::ResourceTable`] issues handles.
            ///
            /// Each public field holds the field of the same name. A private
            /// field of zero size rules out a struct expression, so a value is
            /// created with [`Self::new`].
            ///
            /// The struct is larger than the structure in GPU memory, because
            /// a handle also names the table that issued it. A
            /// [`slango::Buffer`] of the struct holds the bytes that the
            /// shader reads and binds to a structured buffer of the structure.
            #[derive(Clone, Copy, Debug, PartialEq #total)]
            pub struct #name {
                #(#declarations)*
            }

            impl #name {
                /// Returns the structure with the given fields.
                #[must_use]
                #expect
                pub const fn new(#(#fields: #types),*) -> Self {
                    Self {
                        #(#fields,)*
                        #(#zeroes)*
                    }
                }
            }

            #implementation
        })
    }
}

/// Returns the implementation of the hidden trait of `slango` that makes the
/// struct `name` the element of a structured buffer, with the statements of
/// `handles` that give the descriptor handles of a value when it holds any.
fn struct_element(
    name: &Ident,
    layout: &Layout<'_>,
    writes: &[TokenStream],
    reads: &[TokenStream],
    handles: Option<&[TokenStream]>,
) -> Result<TokenStream> {
    let slang_name = &layout.structure.name;
    let size = Literal::u64_unsuffixed(layout.structure.size);
    let mut struct_fields = Vec::new();
    offsets(layout.structure, layout.pointees, "", 0, &mut struct_fields)?;
    let handles = handles.map(|statements| {
        quote! {
            fn handles(
                &self,
                base: usize,
                out: &mut ::std::vec::Vec<(usize, ::slango::ResourceHandle)>,
            ) {
                #(#statements)*
            }
        }
    });
    Ok(quote! {
        impl ::slango::__private::StructElement for #name {
            const SLANG_NAME: &'static str = #slang_name;
            const STRIDE: usize = #size;
            const FIELDS: &'static [::slango::__private::StructField] = &[
                #(#struct_fields),*
            ];

            fn write_bytes(&self, out: &mut ::std::vec::Vec<u8>) {
                #(#writes)*
            }

            fn read_bytes(bytes: &[u8]) -> ::core::option::Option<Self> {
                if bytes.len() != #size {
                    return ::core::option::Option::None;
                }
                ::core::option::Option::Some(Self {
                    #(#reads)*
                })
            }

            #handles
        }
    })
}

/// Returns the statement that gives the descriptor handles in `field` with
/// their offsets from the start of the buffer, or `None` for a plain value.
fn handles_of(field: &Ident, placed: &Placed) -> Option<TokenStream> {
    let base = if placed.offset == 0 {
        quote!(base)
    } else {
        let offset = Literal::u64_unsuffixed(placed.offset);
        quote!(base + #offset)
    };
    match placed.content {
        Content::Value { .. } => None,
        Content::Structure { .. } => Some(quote! {
            ::slango::__private::StructElement::handles(&self.#field, #base, out);
        }),
        Content::Handle => Some(quote! {
            out.push((#base, ::core::convert::Into::into(self.#field)));
        }),
    }
}

/// The Rust names of a structure and of its fields, in the order of its
/// members.
#[derive(Clone, Copy, Debug)]
struct Names<'a> {
    structure: &'a Ident,
    fields: &'a [Ident],
}

/// The parts of the items of a structure in a structured buffer, which the
/// generator fills field by field in the order of their offsets.
#[derive(Debug, Default)]
struct Parts {
    paddings: usize,
    declarations: Vec<TokenStream>,
    zeroes: Vec<TokenStream>,
    assertions: Vec<TokenStream>,
    writes: Vec<TokenStream>,
    reads: Vec<TokenStream>,
}

impl Parts {
    fn padding(&mut self, bytes: u64, structure: &str, scope: &mut Scope) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        let field = scope.take(
            format!("_padding{}", self.paddings),
            format!("the padding of the structure `{structure}`"),
        )?;
        self.paddings += 1;
        self.gap(bytes);
        let bytes = Literal::u64_unsuffixed(bytes);
        self.declarations.push(quote!(#field: [u8; #bytes],));
        let zero = quote!(#field: [0; #bytes],);
        self.zeroes.push(zero.clone());
        self.reads.push(zero);
        Ok(())
    }

    /// Writes zero in each byte of a gap in the layout.
    fn gap(&mut self, bytes: u64) {
        if bytes > 0 {
            let bytes = Literal::u64_unsuffixed(bytes);
            self.writes
                .push(quote!(out.extend_from_slice(&[0_u8; #bytes]);));
        }
    }

    /// Adds a private field of zero size and alignment 1 to a structure
    /// without padding, which changes neither its size nor its layout.
    fn seal(&mut self, structure: &str, scope: &mut Scope) -> Result<()> {
        let field = scope.take(
            format!("_padding{}", self.paddings),
            format!("the padding of the structure `{structure}`"),
        )?;
        self.declarations.push(quote!(#field: [u8; 0],));
        let empty = quote!(#field: [],);
        self.zeroes.push(empty.clone());
        self.reads.push(empty);
        Ok(())
    }

    fn assert_offset(&mut self, name: &Ident, field: &Ident, placed: &Placed) {
        let offset = Literal::u64_unsuffixed(placed.offset);
        let message = format!(
            "the offset of the field `{field}` of the struct `{name}` differs from the offset that Slang gives it"
        );
        self.assertions.push(quote! {
            ::core::assert!(::core::mem::offset_of!(#name, #field) == #offset, #message);
        });
    }

    fn field(
        &mut self,
        field: &Ident,
        declaration: TokenStream,
        placed: &Placed,
        ty: &TokenStream,
    ) {
        let offset = Literal::u64_unsuffixed(placed.offset);
        self.declarations.push(declaration);
        match &placed.content {
            Content::Value { scalar, packed } => {
                let scalar = scalar_type(*scalar);
                self.writes
                    .push(write_value(&quote!(self.#field), packed, 0));
                let read = read_value(&scalar, packed, placed.offset);
                self.reads.push(quote!(#field: #read,));
            }
            Content::Structure { size } => {
                let end = Literal::u64_unsuffixed(placed.offset + size);
                self.writes.push(quote! {
                    ::slango::__private::StructElement::write_bytes(&self.#field, out);
                });
                self.reads.push(quote! {
                    #field: <#ty as ::slango::__private::StructElement>::read_bytes(bytes.get(#offset..#end)?)?,
                });
            }
            Content::Handle => {
                self.writes.push(quote! {
                    out.extend_from_slice(&::slango::__private::HandleElement::to_bytes(self.#field));
                });
                self.reads.push(quote! {
                    #field: <#ty as ::slango::__private::HandleElement>::from_bytes(*bytes.get(#offset..)?.first_chunk()?),
                });
            }
        }
    }
}

/// Returns the layout of `structure` from what each of its fields holds in
/// that layout, in the order of the fields, with the padding before each
/// field and after the last.
fn place<'a>(
    structure: &'a Structure,
    sized: Vec<Held>,
    at: Use<'_>,
    pointees: &'a [Pointee],
) -> Result<Layout<'a>> {
    let mut fields = Vec::with_capacity(sized.len());
    let mut end = 0_u64;
    for (field, Held { content, size }) in structure.fields.iter().zip(sized) {
        let padding = field.offset.checked_sub(end).ok_or_else(|| {
            field_error(
                structure,
                field,
                at,
                &format!("at the offset {}, inside the field before it", field.offset),
            )
        })?;
        end = field.offset.checked_add(size).ok_or_else(|| {
            field_error(
                structure,
                field,
                at,
                &format!("at the offset {}, beyond any Rust struct", field.offset),
            )
        })?;
        fields.push(Placed {
            padding,
            offset: field.offset,
            content,
        });
    }
    let tail = structure.size.checked_sub(end).ok_or_else(|| {
        unsupported(
            at.owner,
            at.parameter,
            &format!(
                "the structure `{}` has a size of {} bytes, which ends before its last field",
                structure.name, structure.size
            ),
        )
    })?;
    Ok(Layout {
        structure,
        fields,
        tail,
        pointees,
    })
}

/// Appends the tokens of the name, the offset, and the type of each field of
/// `structure`, which starts at `base` under the path `prefix`, with each
/// field of a nested structure after the field that holds it. `pointees` holds
/// the elements of the buffers that the handles of the module name.
fn offsets(
    structure: &Structure,
    pointees: &[Pointee],
    prefix: &str,
    base: u64,
    out: &mut Vec<TokenStream>,
) -> Result<()> {
    for field in &structure.fields {
        let path = if prefix.is_empty() {
            field.name.clone()
        } else {
            format!("{prefix}.{}", field.name)
        };
        let offset = base.saturating_add(field.offset);
        let literal = Literal::u64_unsuffixed(offset);
        let ty = match &field.ty {
            FieldType::Value(value) => {
                let name = slang_value_type(value);
                quote!(::slango::__private::StructFieldType::Plain(#name))
            }
            FieldType::Structure(inner) => {
                let name = &inner.name;
                quote!(::slango::__private::StructFieldType::Structure(#name))
            }
            FieldType::Handle(handle) => {
                let name = slang_handle_type(handle, pointees);
                let ty = handle_type(handle, pointees).map_err(|refusal| {
                    refusal.into_error(|text| {
                        Error::new(ErrorKind::Unsupported, GENERATE).with_detail(format!(
                            "the field `{path}` of the structure `{}` is {text}",
                            structure.name
                        ))
                    })
                })?;
                quote! {
                    ::slango::__private::StructFieldType::Handle(
                        #name,
                        ::slango::__private::HandleFieldType::of::<#ty>(),
                    )
                }
            }
            FieldType::Other { name } => {
                quote!(::slango::__private::StructFieldType::Plain(#name))
            }
        };
        out.push(quote! {
            ::slango::__private::StructField { name: #path, offset: #literal, ty: #ty }
        });
        if let FieldType::Structure(inner) = &field.ty {
            offsets(inner, pointees, &path, offset, out)?;
        }
    }
    Ok(())
}

/// Returns the name of the member at `path` of the structure at `structure`,
/// or [`None`] when `path` is not directly inside it.
fn child<'a>(path: &'a str, structure: &str) -> Option<&'a str> {
    inside(path, structure).filter(|rest| !rest.contains('.'))
}

/// Returns the error for a field of `structure` that a generated struct does
/// not support, where `what` says what the field is.
fn field_error(structure: &Structure, field: &Field, at: Use<'_>, what: &str) -> Error {
    unsupported(
        at.owner,
        at.parameter,
        &format!(
            "the field `{}` of the structure `{}` is {what}, which a generated struct does not support",
            field.name, structure.name
        ),
    )
}

/// Returns the statements that append the scalars of `value`, a plain value
/// of the shape `packed`, to `out` in little-endian order.
fn write_value(value: &TokenStream, packed: &Packed, depth: usize) -> TokenStream {
    match &packed.shape {
        PackedShape::Scalar => quote!(out.extend_from_slice(&#value.to_le_bytes());),
        PackedShape::Array { element, .. } => {
            let item = format_ident!("item{depth}");
            let inner = write_value(&quote!(#item), element, depth + 1);
            quote! {
                for #item in #value {
                    #inner
                }
            }
        }
    }
}

/// Returns the expression that reads a plain value of the shape `packed`
/// from `bytes` at `offset`.
fn read_value(scalar: &TokenStream, packed: &Packed, offset: u64) -> TokenStream {
    match &packed.shape {
        PackedShape::Scalar => {
            let offset = Literal::u64_unsuffixed(offset);
            quote!(#scalar::from_le_bytes(*bytes.get(#offset..)?.first_chunk()?))
        }
        PackedShape::Array { length, element } => {
            let items = (0..*length)
                .map(|index| read_value(scalar, element, offset + index * element.size));
            quote!([#(#items),*])
        }
    }
}

/// Returns the shape of a plain value in a structured buffer with its size,
/// or what the value is when a Rust array does not lay it out as Slang does.
fn packed(value: &ValueType) -> std::result::Result<Packed, String> {
    if value.scalar == Scalar::Bool {
        return Err(match value.shape {
            Shape::Scalar => "a `bool`".to_owned(),
            _ => "made of `bool` values".to_owned(),
        });
    }
    packed_shape(&value.shape)
}

fn packed_shape(shape: &Shape) -> std::result::Result<Packed, String> {
    let scalar = || Packed {
        shape: PackedShape::Scalar,
        size: SCALAR_SIZE,
    };
    match shape {
        Shape::Scalar => Ok(scalar()),
        Shape::Vector { length } => Ok(Packed {
            shape: PackedShape::Array {
                length: u64::from(*length),
                element: Box::new(scalar()),
            },
            size: u64::from(*length) * SCALAR_SIZE,
        }),
        Shape::Matrix { .. } => Err("a matrix".to_owned()),
        Shape::Array {
            length,
            stride,
            element,
        } => {
            let element = packed_shape(element)?;
            let element_size = element.size;
            if *stride != element_size {
                return Err(format!(
                    "an array whose stride of {stride} bytes differs from the {element_size} bytes of its element"
                ));
            }
            let size = length.checked_mul(element_size).ok_or_else(|| {
                format!(
                    "an array of {length} elements of {element_size} bytes, beyond any Rust struct"
                )
            })?;
            Ok(Packed {
                shape: PackedShape::Array {
                    length: *length,
                    element: Box::new(element),
                },
                size,
            })
        }
    }
}

/// Returns the expression of a plain value with zero in every scalar.
fn zero(scalar: Scalar, shape: &Shape) -> TokenStream {
    let repeated = |element: TokenStream, length: u64| {
        let length = Literal::u64_unsuffixed(length);
        quote!([#element; #length])
    };
    let zero_scalar = || match scalar {
        Scalar::Bool => quote!(false),
        Scalar::Int32 | Scalar::Uint32 => quote!(0),
        Scalar::Float32 => quote!(0.0),
    };
    match shape {
        Shape::Scalar => zero_scalar(),
        Shape::Vector { length } => repeated(zero_scalar(), u64::from(*length)),
        Shape::Matrix { rows, columns } => repeated(
            repeated(zero_scalar(), u64::from(*columns)),
            u64::from(*rows),
        ),
        Shape::Array {
            length, element, ..
        } => repeated(zero(scalar, element), *length),
    }
}

/// Returns the lint exception of a `new` with one argument for each of
/// `count` fields, when Clippy's default limit of 7 arguments lints it.
fn many_arguments(count: usize) -> Option<TokenStream> {
    (count > 7).then(|| {
        quote! {
            #[expect(
                clippy::too_many_arguments,
                reason = "`new` takes one argument for each field of the Slang structure"
            )]
        }
    })
}

#[cfg(test)]
mod tests;

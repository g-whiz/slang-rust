use slang_compiler::Diagnostics;

use crate::__private::ENCODING_VERSION;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{
    self, Access, Attribute, Binding, Compiled, CompiledKernel, CompiledRender, ElementType, Field,
    FieldType, Handle, HandleType, KernelLayout, MAX_POINTEES, Numbers, PlainValue, Rejection,
    RenderLayout, RenderStage, Resource, SCALAR_SIZE, Scalar, Shape, Structure, UniformBlock,
    UniformStructure, UsableRender, Usage,
};
use crate::texture::{TexelKind, TextureShape, TextureType};

/// The bytes with which every encoded snapshot starts, before its version.
const MAGIC: [u8; 8] = *b"slango\0S";

/// The deepest nesting of arrays in a shape, or of structures in a
/// structure, that the encoding holds, so that a decode of any input
/// recurses a bounded number of times.
const MAX_DEPTH: u32 = 256;

/// The largest descriptor set that a binding of the encoding names, far
/// above the bind groups that any wgpu device allows, so that a load of any
/// decoded input creates a bounded number of bind group layouts.
const MAX_SET: u32 = 255;

/// The code of the scalar type of a plain value that is a `bool` of one
/// byte, beside the codes 0 to 3 of the scalar types, whose scalars take 4
/// bytes.
const ONE_BYTE_BOOL: u8 = 4;

const ENCODE: &str = "encode a layout snapshot";
const DECODE: &str = "load a precompiled module";

/// Encodes a snapshot as a private, versioned byte string: [`MAGIC`],
/// [`ENCODING_VERSION`] as a little-endian `u32`, and the records of the
/// snapshot, each integer little-endian, each count and byte length a `u32`,
/// and each enumeration a tag byte.
pub(crate) fn encode(compiled: &Compiled) -> Result<Vec<u8>> {
    let mut writer = Writer {
        bytes: MAGIC.to_vec(),
        overflow: false,
    };
    writer.u32(ENCODING_VERSION);
    let Compiled { kernels, render } = compiled;
    if let Some((name, uses)) = kernels.iter().find_map(|kernel| {
        let CompiledKernel { layout, .. } = kernel;
        let uses = layout::cooperative_use(&layout.bindings, kernel.cooperative_vectors)?;
        Some((&layout.name, uses))
    }) {
        return Err(Error::new(ErrorKind::Unsupported, ENCODE).with_detail(format!(
            "the kernel `{name}` {uses}, which only `Device::load_module` loads, on a device with cooperative vectors"
        )));
    }
    writer.list(kernels, Writer::kernel);
    writer.list(render, Writer::render);
    if writer.overflow {
        return Err(Error::new(ErrorKind::UnsupportedParameter, ENCODE).with_detail(format!(
            "the snapshot holds a list longer than {} items, nests deeper than {MAX_DEPTH} levels, or has a binding in a set above {MAX_SET}",
            u32::MAX
        )));
    }
    Ok(writer.bytes)
}

/// Decodes a byte string that [`encode`] wrote, and fails with
/// [`ErrorKind::InvalidArgument`] on a byte string of another version, a
/// truncated or malformed one, or one with trailing bytes.
pub(crate) fn decode(bytes: &[u8]) -> Result<Compiled> {
    let mut input = Reader { bytes };
    if input.take(MAGIC.len()) != Some(MAGIC.as_slice()) {
        return Err(invalid(
            "the bytes are not an encoded snapshot of slango".to_owned(),
        ));
    }
    let version = input.u32().ok_or_else(malformed)?;
    if version != ENCODING_VERSION {
        return Err(invalid(format!(
            "the encoded snapshot has version {version}, and slango reads version {ENCODING_VERSION}"
        )));
    }
    let kernels = input.list(Reader::kernel).ok_or_else(malformed)?;
    let render = input.list(Reader::render).ok_or_else(malformed)?;
    if !input.bytes.is_empty() {
        return Err(invalid(format!(
            "the encoded snapshot has {} trailing bytes",
            input.bytes.len()
        )));
    }
    Ok(Compiled { kernels, render })
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, DECODE).with_detail(detail)
}

fn malformed() -> Error {
    invalid("the encoded snapshot is truncated or malformed".to_owned())
}

struct Writer {
    bytes: Vec<u8>,
    /// Whether a count, a length, or a nesting did not fit the encoding.
    overflow: bool,
}

impl Writer {
    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn bool(&mut self, value: bool) {
        self.u8(value.into());
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn count(&mut self, count: usize) {
        if let Ok(count) = u32::try_from(count) {
            self.u32(count);
        } else {
            self.overflow = true;
        }
    }

    fn list<T>(&mut self, items: &[T], mut write: impl FnMut(&mut Self, &T)) {
        self.count(items.len());
        for item in items {
            write(self, item);
        }
    }

    fn str(&mut self, text: &str) {
        self.count(text.len());
        self.bytes.extend_from_slice(text.as_bytes());
    }

    fn words(&mut self, words: &[u32]) {
        self.list(words, |writer, word| writer.u32(*word));
    }

    fn kernel(&mut self, kernel: &CompiledKernel) {
        let CompiledKernel {
            layout,
            spirv,
            cooperative_vectors: _,
        } = kernel;
        let KernelLayout {
            name,
            thread_group_size,
            bindings,
            immediates,
            structures,
            uses_heap,
        } = layout;
        self.str(name);
        for size in thread_group_size {
            self.u32(*size);
        }
        self.bindings(bindings);
        self.immediates(immediates.as_ref());
        self.list(structures, |writer, structure| {
            let UniformStructure { path, name } = structure;
            writer.str(path);
            writer.str(name);
        });
        self.bool(*uses_heap);
        self.words(spirv);
    }

    fn render(&mut self, record: &CompiledRender) {
        let CompiledRender {
            name,
            stage,
            usable,
        } = record;
        self.str(name);
        self.u8(match stage {
            RenderStage::Vertex => 0,
            RenderStage::Fragment => 1,
        });
        match usable {
            Ok(UsableRender { layout, spirv }) => {
                let RenderLayout {
                    bindings,
                    immediates,
                    attributes,
                    uses_heap,
                } = layout;
                self.u8(0);
                self.bindings(bindings);
                self.immediates(immediates.as_ref());
                self.list(attributes, Self::attribute);
                self.bool(*uses_heap);
                self.words(spirv);
            }
            Err(Rejection {
                kind,
                detail,
                diagnostics,
            }) => {
                self.u8(1);
                self.u8(kind_tag(*kind));
                self.str(detail);
                self.str(diagnostics.as_str());
            }
        }
    }

    fn attribute(&mut self, attribute: &Attribute) {
        let Attribute {
            path,
            location,
            scalar,
            components,
            usage,
        } = attribute;
        self.str(path);
        self.u32(*location);
        self.scalar(*scalar);
        self.u32(*components);
        self.usage(*usage);
    }

    /// Writes every binding apart from those for a cooperative vector matrix,
    /// which no entry point of an encoded snapshot uses and which nothing
    /// could fill.
    fn bindings(&mut self, bindings: &[Binding]) {
        let bindings: Vec<&Binding> = bindings
            .iter()
            .filter(|binding| !matches!(binding.resource, Resource::CooperativeVectorMatrix { .. }))
            .collect();
        self.list(&bindings, |writer, binding| writer.binding(binding));
    }

    fn binding(&mut self, binding: &Binding) {
        let Binding {
            path,
            set,
            index,
            usage,
            resource,
        } = binding;
        if *set > MAX_SET {
            self.overflow = true;
        }
        self.str(path);
        self.u32(*set);
        self.u32(*index);
        self.usage(*usage);
        match resource {
            Resource::StorageBuffer {
                access,
                stride,
                element,
                pointees,
            } => {
                self.u8(0);
                self.access(*access);
                self.u64(*stride);
                self.element(element);
                self.list(pointees, Self::element);
            }
            Resource::UniformBuffer(block) => {
                self.u8(1);
                self.block(block);
            }
            Resource::Texture(TextureType {
                shape,
                kind,
                access,
            }) => {
                self.u8(2);
                self.u8(match shape {
                    TextureShape::D2 => 0,
                    TextureShape::D2Array => 1,
                    TextureShape::D3 => 2,
                    TextureShape::Cube => 3,
                    TextureShape::CubeArray => 4,
                });
                self.u8(match kind {
                    TexelKind::Float => 0,
                    TexelKind::Sint => 1,
                    TexelKind::Uint => 2,
                });
                self.access(*access);
            }
            Resource::Sampler { compares } => {
                self.u8(3);
                self.u8(u8::from(*compares));
            }
            Resource::AccelerationStructure => self.u8(4),
            Resource::CooperativeVectorMatrix { .. } => self.overflow = true,
        }
    }

    fn access(&mut self, access: Access) {
        self.u8(match access {
            Access::ReadOnly => 0,
            Access::ReadWrite => 1,
        });
    }

    fn element(&mut self, element: &ElementType) {
        match element {
            ElementType::Plain { scalar, components } => {
                self.u8(0);
                self.scalar(*scalar);
                self.u32(*components);
            }
            ElementType::OtherPlain { name } => {
                self.u8(1);
                self.str(name);
            }
            ElementType::Structure(structure) => {
                self.u8(2);
                self.structure(structure, 0);
            }
            ElementType::Composite => self.u8(3),
            ElementType::Handle(handle) => {
                self.u8(4);
                self.handle(handle);
            }
        }
    }

    fn handle(&mut self, handle: &HandleType) {
        match handle {
            HandleType::Buffer {
                access,
                stride,
                pointee,
            } => {
                self.u8(0);
                self.access(*access);
                self.u64(*stride);
                self.count(*pointee);
            }
            HandleType::Texture => self.u8(1),
            HandleType::Sampler => self.u8(2),
            HandleType::AccelerationStructure => self.u8(3),
            HandleType::Other { name } => {
                self.u8(4);
                self.str(name);
            }
        }
    }

    fn structure(&mut self, structure: &Structure, depth: u32) {
        if depth >= MAX_DEPTH {
            self.overflow = true;
            return;
        }
        let Structure { name, size, fields } = structure;
        self.str(name);
        self.u64(*size);
        self.list(fields, |writer, field| {
            let Field { name, offset, ty } = field;
            writer.str(name);
            writer.u64(*offset);
            match ty {
                FieldType::Plain { scalar, shape } => {
                    writer.u8(0);
                    writer.scalar(*scalar);
                    writer.shape(shape, 0);
                }
                FieldType::Structure(inner) => {
                    writer.u8(1);
                    writer.structure(inner, depth.saturating_add(1));
                }
                FieldType::Other { name } => {
                    writer.u8(2);
                    writer.str(name);
                }
                FieldType::Handle(handle) => {
                    writer.u8(3);
                    writer.handle(handle);
                }
            }
        });
    }

    fn immediates(&mut self, immediates: Option<&UniformBlock>) {
        match immediates {
            None => self.u8(0),
            Some(block) => {
                self.u8(1);
                self.block(block);
            }
        }
    }

    fn block(&mut self, block: &UniformBlock) {
        let UniformBlock {
            size,
            values,
            pointers: _,
            handles,
        } = block;
        self.u64(*size);
        self.list(values, Self::plain_value);
        self.list(handles, |writer, handle| {
            let Handle {
                path,
                values_before,
                ty,
                pointees,
                numbers,
            } = handle;
            writer.str(path);
            writer.count(*values_before);
            writer.handle(ty);
            writer.list(pointees, Self::element);
            match numbers {
                Numbers::None => writer.u32(0),
                Numbers::Plain(plain) => {
                    writer.u32(1);
                    writer.plain_value(plain);
                }
                Numbers::Unsupported(what) => {
                    writer.u32(2);
                    writer.str(what);
                }
            }
        });
    }

    fn plain_value(&mut self, value: &PlainValue) {
        let PlainValue {
            path,
            offset,
            size,
            scalar,
            scalar_size,
            shape,
        } = value;
        self.str(path);
        self.u64(*offset);
        self.u64(*size);
        self.plain_scalar(*scalar, *scalar_size);
        self.shape(shape, 0);
    }

    fn shape(&mut self, shape: &Shape, depth: u32) {
        if depth >= MAX_DEPTH {
            self.overflow = true;
            return;
        }
        match shape {
            Shape::Scalar => self.u8(0),
            Shape::Vector { length } => {
                self.u8(1);
                self.u32(*length);
            }
            Shape::Matrix {
                rows,
                columns,
                row_stride,
            } => {
                self.u8(2);
                self.u32(*rows);
                self.u32(*columns);
                self.u64(*row_stride);
            }
            Shape::Array {
                length,
                stride,
                element,
            } => {
                self.u8(3);
                self.u64(*length);
                self.u64(*stride);
                self.shape(element, depth.saturating_add(1));
            }
        }
    }

    /// Writes the scalar type of a plain value with the size of its scalars,
    /// which is 4 bytes but for a `bool` of 1 byte, which takes a code of its
    /// own.
    fn plain_scalar(&mut self, scalar: Scalar, scalar_size: u64) {
        if scalar == Scalar::Bool && scalar_size == 1 {
            self.u8(ONE_BYTE_BOOL);
        } else {
            self.scalar(scalar);
        }
    }

    fn scalar(&mut self, scalar: Scalar) {
        self.u8(match scalar {
            Scalar::Bool => 0,
            Scalar::Int32 => 1,
            Scalar::Uint32 => 2,
            Scalar::Float32 => 3,
        });
    }

    fn usage(&mut self, usage: Usage) {
        self.u8(match usage {
            Usage::Used => 0,
            Usage::Unused => 1,
        });
    }
}

fn kind_tag(kind: ErrorKind) -> u8 {
    match kind {
        ErrorKind::Compile => 0,
        ErrorKind::NoAdapter => 1,
        ErrorKind::DeviceRequest => 2,
        ErrorKind::UnsupportedShader => 3,
        ErrorKind::UnsupportedParameter => 4,
        ErrorKind::NotFound => 5,
        ErrorKind::InvalidArgument => 6,
        ErrorKind::Backend => 7,
        ErrorKind::Unsupported => 8,
        ErrorKind::Io => 9,
    }
}

/// The reader of an encoded snapshot, whose every method returns `None` on
/// bytes that [`Writer`] cannot have written.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.bytes.split_at_checked(len)?;
        self.bytes = tail;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(u8::from_le_bytes)
    }

    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    /// Reads a count of items, each of which takes at least one byte, so a
    /// count above the number of bytes left is malformed.
    fn count(&mut self) -> Option<usize> {
        let count = usize::try_from(self.u32()?).ok()?;
        (count <= self.bytes.len()).then_some(count)
    }

    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let count = self.count()?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(read(self)?);
        }
        Some(items)
    }

    fn string(&mut self) -> Option<String> {
        let len = self.count()?;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn words(&mut self) -> Option<Vec<u32>> {
        self.list(Self::u32)
    }

    fn kernel(&mut self) -> Option<CompiledKernel> {
        let name = self.string()?;
        let thread_group_size = [self.u32()?, self.u32()?, self.u32()?];
        let bindings = self.list(Self::binding)?;
        let immediates = match self.u8()? {
            0 => None,
            1 => Some(self.block()?),
            _ => return None,
        };
        let structures = self.list(|reader| {
            Some(UniformStructure {
                path: reader.string()?,
                name: reader.string()?,
            })
        })?;
        let uses_heap = self.bool()?;
        let spirv = self.words()?;
        Some(CompiledKernel {
            layout: KernelLayout {
                name,
                thread_group_size,
                bindings,
                immediates,
                structures,
                uses_heap,
            },
            spirv,
            cooperative_vectors: false,
        })
    }

    fn render(&mut self) -> Option<CompiledRender> {
        let name = self.string()?;
        let stage = match self.u8()? {
            0 => RenderStage::Vertex,
            1 => RenderStage::Fragment,
            _ => return None,
        };
        let usable = match self.u8()? {
            0 => {
                let bindings = self.list(Self::binding)?;
                let immediates = match self.u8()? {
                    0 => None,
                    1 => Some(self.block()?),
                    _ => return None,
                };
                let attributes = self.list(Self::attribute)?;
                let uses_heap = self.bool()?;
                let spirv = self.words()?;
                Ok(UsableRender {
                    layout: RenderLayout {
                        bindings,
                        immediates,
                        attributes,
                        uses_heap,
                    },
                    spirv,
                })
            }
            1 => {
                let kind = kind_of_tag(self.u8()?)?;
                let detail = self.string()?;
                let diagnostics = Diagnostics::new(self.string()?);
                Err(Rejection {
                    kind,
                    detail,
                    diagnostics,
                })
            }
            _ => return None,
        };
        Some(CompiledRender {
            name,
            stage,
            usable,
        })
    }

    fn attribute(&mut self) -> Option<Attribute> {
        Some(Attribute {
            path: self.string()?,
            location: self.u32()?,
            scalar: self.scalar()?,
            components: self.u32()?,
            usage: self.usage()?,
        })
    }

    fn binding(&mut self) -> Option<Binding> {
        let path = self.string()?;
        let set = self.u32().filter(|&set| set <= MAX_SET)?;
        let index = self.u32()?;
        let usage = self.usage()?;
        let resource = match self.u8()? {
            0 => {
                let access = self.access()?;
                let stride = self.u64()?;
                let element = self.element()?;
                let pointees = self.pointees()?;
                if !names_only(&element, pointees.len()) {
                    return None;
                }
                Resource::StorageBuffer {
                    access,
                    stride,
                    element,
                    pointees,
                }
            }
            1 => Resource::UniformBuffer(self.block()?),
            2 => Resource::Texture(TextureType {
                shape: match self.u8()? {
                    0 => TextureShape::D2,
                    1 => TextureShape::D2Array,
                    2 => TextureShape::D3,
                    3 => TextureShape::Cube,
                    4 => TextureShape::CubeArray,
                    _ => return None,
                },
                kind: match self.u8()? {
                    0 => TexelKind::Float,
                    1 => TexelKind::Sint,
                    2 => TexelKind::Uint,
                    _ => return None,
                },
                access: self.access()?,
            }),
            3 => Resource::Sampler {
                compares: match self.u8()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                },
            },
            4 => Resource::AccelerationStructure,
            _ => return None,
        };
        Some(Binding {
            path,
            set,
            index,
            usage,
            resource,
        })
    }

    /// Reads the element types that the handles of one parameter lead to, each
    /// of which names only types before it, so that no type leads to itself.
    /// They are at most as many as the walk describes, because the text of an
    /// error follows a chain of them by recursion.
    fn pointees(&mut self) -> Option<Vec<ElementType>> {
        let pointees = self.list(Self::element)?;
        if pointees.len() > MAX_POINTEES {
            return None;
        }
        pointees
            .iter()
            .enumerate()
            .all(|(position, element)| names_only(element, position))
            .then_some(pointees)
    }

    fn element(&mut self) -> Option<ElementType> {
        Some(match self.u8()? {
            0 => ElementType::Plain {
                scalar: self.scalar()?,
                components: self.u32()?,
            },
            1 => ElementType::OtherPlain {
                name: self.string()?,
            },
            2 => ElementType::Structure(self.structure(0)?),
            3 => ElementType::Composite,
            4 => ElementType::Handle(self.handle()?),
            _ => return None,
        })
    }

    fn handle(&mut self) -> Option<HandleType> {
        Some(match self.u8()? {
            0 => HandleType::Buffer {
                access: self.access()?,
                stride: self.u64()?,
                pointee: usize::try_from(self.u32()?).ok()?,
            },
            1 => HandleType::Texture,
            2 => HandleType::Sampler,
            3 => HandleType::AccelerationStructure,
            4 => HandleType::Other {
                name: self.string()?,
            },
            _ => return None,
        })
    }

    fn access(&mut self) -> Option<Access> {
        Some(match self.u8()? {
            0 => Access::ReadOnly,
            1 => Access::ReadWrite,
            _ => return None,
        })
    }

    fn structure(&mut self, depth: u32) -> Option<Structure> {
        if depth >= MAX_DEPTH {
            return None;
        }
        let name = self.string()?;
        let size = self.u64()?;
        let fields = self.list(|reader| {
            let name = reader.string()?;
            let offset = reader.u64()?;
            let ty = match reader.u8()? {
                0 => FieldType::Plain {
                    scalar: reader.scalar()?,
                    shape: reader.shape(0)?,
                },
                1 => FieldType::Structure(reader.structure(depth.saturating_add(1))?),
                2 => FieldType::Other {
                    name: reader.string()?,
                },
                3 => FieldType::Handle(reader.handle()?),
                _ => return None,
            };
            Some(Field { name, offset, ty })
        })?;
        Some(Structure { name, size, fields })
    }

    fn block(&mut self) -> Option<UniformBlock> {
        let size = self.u64()?;
        let values = self.list(Self::plain_value)?;
        let handles = self.list(|reader| {
            let path = reader.string()?;
            let values_before = usize::try_from(reader.u32()?).ok()?;
            let ty = reader.handle()?;
            let pointees = reader.pointees()?;
            if !is_before(&ty, pointees.len()) {
                return None;
            }
            Some(Handle {
                path,
                values_before,
                ty,
                pointees,
                numbers: match reader.u32()? {
                    0 => Numbers::None,
                    1 => Numbers::Plain(reader.plain_value()?),
                    2 => Numbers::Unsupported(reader.string()?),
                    _ => return None,
                },
            })
        })?;
        Some(UniformBlock {
            size,
            values,
            pointers: Vec::new(),
            handles,
        })
    }

    fn plain_value(&mut self) -> Option<PlainValue> {
        let path = self.string()?;
        let offset = self.u64()?;
        let size = self.u64()?;
        let (scalar, scalar_size) = self.plain_scalar()?;
        Some(PlainValue {
            path,
            offset,
            size,
            scalar,
            scalar_size,
            shape: self.shape(0)?,
        })
    }

    fn shape(&mut self, depth: u32) -> Option<Shape> {
        if depth >= MAX_DEPTH {
            return None;
        }
        Some(match self.u8()? {
            0 => Shape::Scalar,
            1 => Shape::Vector {
                length: self.u32()?,
            },
            2 => Shape::Matrix {
                rows: self.u32()?,
                columns: self.u32()?,
                row_stride: self.u64()?,
            },
            3 => Shape::Array {
                length: self.u64()?,
                stride: self.u64()?,
                element: Box::new(self.shape(depth.saturating_add(1))?),
            },
            _ => return None,
        })
    }

    /// Reads the scalar type of a plain value with the size of its scalars,
    /// as [`Writer::plain_scalar`] writes them.
    fn plain_scalar(&mut self) -> Option<(Scalar, u64)> {
        let code = self.u8()?;
        if code == ONE_BYTE_BOOL {
            return Some((Scalar::Bool, 1));
        }
        Some((scalar_of(code)?, SCALAR_SIZE))
    }

    fn scalar(&mut self) -> Option<Scalar> {
        scalar_of(self.u8()?)
    }

    fn usage(&mut self) -> Option<Usage> {
        Some(match self.u8()? {
            0 => Usage::Used,
            1 => Usage::Unused,
            _ => return None,
        })
    }
}

/// Returns whether every handle in `element` names one of the first `count`
/// pointees.
fn names_only(element: &ElementType, count: usize) -> bool {
    fn in_structure(structure: &Structure, count: usize) -> bool {
        structure.fields.iter().all(|field| match &field.ty {
            FieldType::Structure(inner) => in_structure(inner, count),
            FieldType::Handle(handle) => is_before(handle, count),
            FieldType::Plain { .. } | FieldType::Other { .. } => true,
        })
    }
    match element {
        ElementType::Structure(structure) => in_structure(structure, count),
        ElementType::Handle(handle) => is_before(handle, count),
        ElementType::Plain { .. } | ElementType::OtherPlain { .. } | ElementType::Composite => true,
    }
}

/// Returns whether `handle` names one of the first `count` pointees, or no
/// buffer.
fn is_before(handle: &HandleType, count: usize) -> bool {
    !matches!(handle, HandleType::Buffer { pointee, .. } if *pointee >= count)
}

fn kind_of_tag(tag: u8) -> Option<ErrorKind> {
    Some(match tag {
        0 => ErrorKind::Compile,
        1 => ErrorKind::NoAdapter,
        2 => ErrorKind::DeviceRequest,
        3 => ErrorKind::UnsupportedShader,
        4 => ErrorKind::UnsupportedParameter,
        5 => ErrorKind::NotFound,
        6 => ErrorKind::InvalidArgument,
        7 => ErrorKind::Backend,
        8 => ErrorKind::Unsupported,
        9 => ErrorKind::Io,
        _ => return None,
    })
}

/// Returns the scalar type of the code `code` of a scalar type.
fn scalar_of(code: u8) -> Option<Scalar> {
    Some(match code {
        0 => Scalar::Bool,
        1 => Scalar::Int32,
        2 => Scalar::Uint32,
        3 => Scalar::Float32,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;

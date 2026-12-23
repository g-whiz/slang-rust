use std::iter;

use super::{Direction, Mode, Signature, ValueType};
use crate::layout::{Scalar, slang_scalar_name, slang_type_name, subscripts};
use crate::marshal::{self, Marshalled};

/// The name of the entry point of every generated kernel.
pub(super) const ENTRY_POINT: &str = "slango_main";

/// The path of the number of elements that a call runs.
pub(super) const COUNT: &str = "slango_arguments.count";

/// Returns the path of the size of the dimension `dimension` of a call.
pub(super) fn size(dimension: usize) -> String {
    format!("slango_arguments.shape{dimension}")
}

/// The path of the number of threads along the first axis of the dispatch.
pub(super) const ROW: &str = "slango_arguments.row";

/// The number of threads along the first axis of a thread group, which has
/// one thread along each other axis.
pub(super) const GROUP_SIZE: u32 = 64;

/// The most bytes of groupshared memory, which the threads of a group share,
/// that a generated kernel uses. It is the default limit of wgpu, and a device
/// can allow less.
const GROUPSHARED_SIZE: u32 = 16_384;

/// The number of bytes of a `float` or a `uint`.
const SCALAR_SIZE: u32 = 4;

/// The position in a gradient that marks a thread without an element of the
/// call. A buffer has fewer elements.
const NO_POSITION: &str = "0xffffffff";

/// How a call gives a parameter its argument.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Form {
    /// The kernel uses no argument for the parameter, which is an `out`
    /// parameter in a derivative.
    Absent,
    Value,
    Tensor {
        /// The dimension of the call that each leading dimension is.
        leading: Vec<usize>,
        /// Whether the kernel uses the gradient of the tensor, which only a
        /// derivative does.
        gradient: bool,
    },
}

/// Everything that the text of a generated kernel depends on and that can
/// differ between two calls of functions of one module, under which the
/// module keeps the kernel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    /// The name of the function.
    pub(super) function: String,
    pub(super) mode: Mode,
    /// The form of the argument of each parameter, in the order of the
    /// parameters.
    pub(super) arguments: Vec<Form>,
    /// The number of dimensions of the call.
    pub(super) rank: usize,
    /// Whether the call has a tensor for the return value, which is the
    /// cotangent of it in a derivative.
    pub(super) result: bool,
}

/// What a generated kernel holds data for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    /// The parameter at a position.
    Argument(usize),
    /// The gradient of the parameter at a position.
    Gradient(usize),
    /// The return value.
    Result,
    /// The cotangent of the return value.
    Cotangent,
}

impl Slot {
    /// Returns the end of the name of each position and stride of the slot.
    fn suffix(self) -> String {
        match self {
            Self::Argument(position) => position.to_string(),
            slot => slot.field(),
        }
    }

    /// Returns the name of the slot in the structure of the plain data.
    fn field(self) -> String {
        match self {
            Self::Argument(position) => format!("a{position}"),
            Self::Gradient(position) => format!("g{position}"),
            Self::Result | Self::Cotangent => "r".to_owned(),
        }
    }

    /// Returns the path of the plain value of the slot.
    pub(super) fn value(self) -> String {
        format!("slango_arguments.{}", self.field())
    }

    /// Returns the path of the offset of the tensor of the slot.
    pub(super) fn offset(self) -> String {
        format!("{}_offset", self.value())
    }

    /// Returns the path of the stride of the tensor of the slot along the
    /// dimension `dimension`.
    pub(super) fn stride(self, dimension: usize) -> String {
        format!("{}_stride{dimension}", self.value())
    }

    /// Returns the path of the buffer of the tensor of the slot.
    pub(super) fn buffer(self) -> String {
        match self {
            Self::Cotangent => "slango_gr".to_owned(),
            slot => format!("slango_{}", slot.field()),
        }
    }

    /// Returns the name of the local variable that holds the value of the
    /// slot for one element of the call.
    fn variable(self) -> String {
        match self {
            Self::Argument(position) => format!("slango_v{position}"),
            Self::Gradient(position) => format!("slango_z{position}"),
            Self::Result => "slango_vr".to_owned(),
            Self::Cotangent => "slango_c".to_owned(),
        }
    }
}

/// The lines of a Slang source, each indented by the blocks around it.
#[derive(Default)]
struct Text {
    lines: String,
    depth: usize,
}

impl Text {
    fn line(&mut self, line: &str) {
        if !line.is_empty() {
            self.lines.push_str(&"    ".repeat(self.depth));
        }
        self.lines.push_str(line);
        self.lines.push('\n');
    }

    fn open(&mut self, head: &str) {
        self.line(head);
        self.line("{");
        self.depth += 1;
    }

    fn close(&mut self, end: &str) {
        self.depth -= 1;
        self.line(end);
    }
}

/// The parts of a type that generated text treats apart: the lengths of its
/// nested arrays, from the outermost to the innermost, and the scalar,
/// vector, or matrix that they hold.
pub(super) struct Parts {
    pub(super) scalar: Scalar,
    lengths: Vec<usize>,
    leaf: Leaf,
}

#[derive(Clone, Copy)]
enum Leaf {
    Scalar,
    Vector(usize),
    Matrix(usize, usize),
}

impl Leaf {
    /// Returns the sizes of the dimensions of the leaf.
    fn sizes(self) -> Vec<usize> {
        match self {
            Self::Scalar => Vec::new(),
            Self::Vector(length) => vec![length],
            Self::Matrix(rows, columns) => vec![rows, columns],
        }
    }
}

/// The number of components of each element of an array that carries a plain
/// value in the constant buffer.
///
/// An element of four components fills the 16 bytes between two elements of
/// an array there. naga ignores a larger distance between smaller elements
/// when it writes the code of Metal, so a kernel would read them from wrong
/// places.
const CARRIER: usize = 4;

impl Parts {
    pub(super) fn of(ty: &ValueType) -> Self {
        let leaf = |scalar, leaf| Self {
            scalar,
            lengths: Vec::new(),
            leaf,
        };
        match *ty {
            ValueType::Scalar(scalar) => leaf(scalar, Leaf::Scalar),
            ValueType::Vector { scalar, length } => leaf(scalar, Leaf::Vector(length)),
            ValueType::Matrix {
                scalar,
                rows,
                columns,
            } => leaf(scalar, Leaf::Matrix(rows, columns)),
            ValueType::Array {
                length,
                ref element,
            } => {
                let mut parts = Self::of(element);
                parts.lengths.insert(0, length);
                parts
            }
        }
    }

    /// Returns the sizes of the dimensions of the type, from the outermost
    /// array to the columns of a matrix.
    pub(super) fn dims(&self) -> Vec<usize> {
        let mut dims = self.lengths.clone();
        dims.extend(self.leaf.sizes());
        dims
    }

    /// Returns the lengths of the nested arrays of vectors that carry a plain
    /// value of the type in the constant buffer, which are empty for a value
    /// that is there as it is. The rows of a matrix are the innermost array.
    fn carriers(&self) -> Vec<usize> {
        let mut lengths = self.lengths.clone();
        if let Leaf::Matrix(rows, _) = self.leaf {
            lengths.push(rows);
        }
        lengths
    }

    /// Returns `value`, a plain value of the type, as the value of its field
    /// in the constant buffer. A `bool` is a `uint` of 0 or 1 there, the
    /// scalar as which it is marshalled, and each row of an array or of a
    /// matrix ends in zeros up to [`CARRIER`] components.
    pub(super) fn field_value(&self, value: &Marshalled) -> Marshalled {
        let scalar = match self.scalar {
            Scalar::Bool => Scalar::Uint32,
            scalar => scalar,
        };
        let mut dims = self.carriers();
        if dims.is_empty() {
            return Marshalled {
                ty: marshal::ValueType::Plain {
                    scalar,
                    dims: self.leaf.sizes(),
                },
                scalars: value.scalars.clone(),
            };
        }
        dims.push(CARRIER);
        let columns = self.leaf.sizes().last().copied().unwrap_or(1);
        Marshalled {
            ty: marshal::ValueType::Plain { scalar, dims },
            scalars: value
                .scalars
                .chunks(columns)
                .flat_map(|row| {
                    row.iter()
                        .copied()
                        .chain(iter::repeat([0; 4]))
                        .take(CARRIER)
                })
                .collect(),
        }
    }

    /// Returns the Slang name of the type, such as `float3[4]`.
    pub(super) fn name(&self) -> String {
        slang_type_name(self.scalar, &self.leaf.sizes(), &self.lengths)
    }

    /// Returns the Slang name of the scalar, vector, or matrix.
    fn leaf_name(&self) -> String {
        slang_type_name::<_, usize>(self.scalar, &self.leaf.sizes(), &[])
    }

    /// Returns the declaration of a variable of the type with the name
    /// `name`.
    fn declaration(&self, name: &str) -> String {
        format!("{} {name}{}", self.leaf_name(), subscripts(&self.lengths))
    }

    /// Returns the declaration of a field that carries a plain value of the
    /// type in the constant buffer.
    fn field(&self, name: &str) -> String {
        let lengths = self.carriers();
        let ty = if self.scalar == Scalar::Bool {
            slang_scalar_name(Scalar::Uint32).to_owned()
        } else if lengths.is_empty() {
            self.leaf_name()
        } else {
            slang_type_name::<_, usize>(self.scalar, &[CARRIER], &[])
        };
        format!("{ty} {name}{}", subscripts(&lengths))
    }

    /// Returns the expression of the scalar, vector, or matrix that the plain
    /// value at `path` holds.
    fn expression_of_field(&self, path: &str) -> String {
        let row = |path: &str, columns: usize| {
            let components: String = "xyzw".chars().take(columns).collect();
            format!("{path}.{components}")
        };
        match self.leaf {
            Leaf::Scalar if self.scalar == Scalar::Bool => format!("{path} != 0"),
            Leaf::Matrix(rows, columns) => {
                let rows: Vec<String> = (0..rows)
                    .map(|index| row(&format!("{path}[{index}]"), columns))
                    .collect();
                format!("{}({})", self.leaf_name(), rows.join(", "))
            }
            Leaf::Scalar | Leaf::Vector(_) if self.lengths.is_empty() => path.to_owned(),
            Leaf::Scalar => row(path, 1),
            Leaf::Vector(length) => row(path, length),
        }
    }

    /// Returns, for each scalar of the leaf in row-major order, its
    /// subscripts in a value and its position after `base`, the position of
    /// the first one, for the tensor of `slot`.
    fn components(&self, slot: Slot, base: &str) -> Vec<(String, String)> {
        let suffix = slot.suffix();
        let term = |index: usize, stride: &str| match index {
            0 => String::new(),
            1 => format!(" + slango_{stride}{suffix}"),
            _ => format!(" + {index} * slango_{stride}{suffix}"),
        };
        match self.leaf {
            Leaf::Scalar => vec![(String::new(), base.to_owned())],
            Leaf::Vector(length) => (0..length)
                .map(|column| {
                    (
                        format!("[{column}]"),
                        format!("{base}{}", term(column, "s")),
                    )
                })
                .collect(),
            Leaf::Matrix(rows, columns) => (0..rows)
                .flat_map(|row| (0..columns).map(move |column| (row, column)))
                .map(|(row, column)| {
                    (
                        format!("[{row}][{column}]"),
                        format!("{base}{}{}", term(row, "w"), term(column, "s")),
                    )
                })
                .collect(),
        }
    }

    /// Returns the expression of the scalar, vector, or matrix whose first
    /// scalar is at `base` in the tensor of `slot`.
    fn expression_of_tensor(&self, slot: Slot, base: &str) -> String {
        let buffer = slot.buffer();
        let scalars: Vec<String> = self
            .components(slot, base)
            .into_iter()
            .map(|(_, position)| format!("{buffer}[{position}]"))
            .collect();
        match self.leaf {
            Leaf::Scalar => scalars.concat(),
            Leaf::Vector(_) | Leaf::Matrix(..) => {
                format!("{}({})", self.leaf_name(), scalars.join(", "))
            }
        }
    }

    /// Writes `body` within one loop for each nested array, with the
    /// subscripts of the loops.
    fn each_element(&self, text: &mut Text, body: impl FnOnce(&mut Text, &str)) {
        each_index(text, &self.lengths, |text, indexes| {
            body(text, &subscripts(indexes));
        });
    }

    /// Returns the number of bytes of groupshared memory with which each
    /// thread of a group stores one value of the type and its position, or
    /// `None` for one past the range of a `u32`.
    fn groupshared_size(&self) -> Option<u32> {
        self.dims()
            .into_iter()
            .try_fold(1_u32, |count, size| {
                count.checked_mul(u32::try_from(size).ok()?)
            })?
            .checked_add(1)?
            .checked_mul(GROUP_SIZE * SCALAR_SIZE)
    }

    /// Declares the position of the first scalar that one element of the call
    /// uses in the tensor of `slot`, whose leading dimensions are the
    /// dimensions `leading` of the call, and the strides of its vector or
    /// matrix.
    fn declare_position(&self, text: &mut Text, slot: Slot, leading: &[usize]) {
        let suffix = slot.suffix();
        let steps = leading.iter().enumerate().map(|(position, dimension)| {
            format!("{} * {}", index(*dimension), slot.stride(position))
        });
        let terms: Vec<String> = iter::once(slot.offset()).chain(steps).collect();
        text.line(&format!("uint slango_p{suffix} = {};", terms.join(" + ")));
        let strides: &[&str] = match self.leaf {
            Leaf::Scalar => &[],
            Leaf::Vector(_) => &["s"],
            Leaf::Matrix(..) => &["w", "s"],
        };
        for (dimension, stride) in (leading.len() + self.lengths.len()..).zip(strides) {
            text.line(&format!(
                "uint slango_{stride}{suffix} = {};",
                slot.stride(dimension)
            ));
        }
    }

    /// Returns the name of the position of the first scalar of the array
    /// element of the loops of [`Parts::each_element`], which it declares, or
    /// that of the whole value when the type is no array. The tensor of
    /// `slot` has `leading` leading dimensions.
    fn element_position(&self, text: &mut Text, slot: Slot, leading: usize) -> String {
        let suffix = slot.suffix();
        let start = format!("slango_p{suffix}");
        if self.lengths.is_empty() {
            return start;
        }
        let terms: Vec<String> = (0..self.lengths.len())
            .map(|dimension| format!("slango_k{dimension} * {}", slot.stride(leading + dimension)))
            .collect();
        let name = format!("slango_e{suffix}");
        text.line(&format!("uint {name} = {start} + {};", terms.join(" + ")));
        name
    }

    /// Declares the variable of `slot` with the value that a tensor with
    /// `leading` leading dimensions holds, or, without a number, with the
    /// plain value.
    fn read(&self, text: &mut Text, slot: Slot, leading: Option<usize>) {
        let variable = slot.variable();
        let mut declared = self.declaration(&variable);
        if !self.lengths.is_empty() {
            text.line(&format!("{declared};"));
        }
        self.each_element(text, |text, subscripts| {
            let value = match leading {
                None => self.expression_of_field(&format!("{}{subscripts}", slot.value())),
                Some(leading) => {
                    let base = self.element_position(text, slot, leading);
                    self.expression_of_tensor(slot, &base)
                }
            };
            if !self.lengths.is_empty() {
                declared = format!("{variable}{subscripts}");
            }
            text.line(&format!("{declared} = {value};"));
        });
    }

    /// Declares the variable of `slot` with zeros.
    fn zero(&self, text: &mut Text, slot: Slot) {
        let zero = if self.lengths.is_empty() {
            format!("({})0", self.leaf_name())
        } else {
            "{}".to_owned()
        };
        text.line(&format!("{} = {zero};", self.declaration(&slot.variable())));
    }

    /// Writes the statement that `statement` returns for each scalar of the
    /// type, from its position in the tensor of `slot`, which has `leading`
    /// leading dimensions, and from the scalar of `value`.
    fn each_scalar(
        &self,
        text: &mut Text,
        slot: Slot,
        leading: usize,
        value: &str,
        statement: impl Fn(&str, &str) -> String,
    ) {
        self.each_element(text, |text, subscripts| {
            let base = self.element_position(text, slot, leading);
            for (component, position) in self.components(slot, &base) {
                text.line(&statement(
                    &position,
                    &format!("{value}{subscripts}{component}"),
                ));
            }
        });
    }

    /// Writes `value` into the tensor of `slot`, which has `leading` leading
    /// dimensions.
    fn write(&self, text: &mut Text, slot: Slot, leading: usize, value: &str) {
        let buffer = slot.buffer();
        self.each_scalar(text, slot, leading, value, |position, scalar| {
            format!("{buffer}[{position}] = {scalar};")
        });
    }
}

/// Writes `body` within one loop for each of `sizes`, with the names of the
/// indexes of the loops.
fn each_index(text: &mut Text, sizes: &[usize], body: impl FnOnce(&mut Text, &[String])) {
    let indexes: Vec<String> = (0..sizes.len())
        .map(|dimension| format!("slango_k{dimension}"))
        .collect();
    for (index, size) in indexes.iter().zip(sizes) {
        text.open(&format!(
            "for (uint {index} = 0; {index} < {size}; {index}++)"
        ));
    }
    body(text, &indexes);
    for _ in sizes {
        text.close("}");
    }
}

/// Returns the subscript of the element at `indexes` of an array that holds
/// the elements of an array of the sizes `sizes` in row-major order, which is
/// empty for a single element without an index.
fn flat_subscript(indexes: &[String], sizes: &[usize]) -> String {
    let flat = indexes.iter().zip(sizes).enumerate().fold(
        String::new(),
        |flat, (dimension, (index, size))| match dimension {
            0 => index.clone(),
            1 => format!("{flat} * {size} + {index}"),
            _ => format!("({flat}) * {size} + {index}"),
        },
    );
    if flat.is_empty() {
        flat
    } else {
        format!("[{flat}]")
    }
}

/// Returns the name of the index of an element along the dimension `dimension`
/// of the call.
fn index(dimension: usize) -> String {
    format!("slango_i{dimension}")
}

/// Declares the index along each of the `rank` dimensions of the call, of
/// which the last varies fastest.
fn declare_indexes(text: &mut Text, rank: usize) {
    let mut rest = "slango_rest".to_owned();
    for dimension in (0..rank).rev() {
        let wrap = match dimension {
            0 => String::new(),
            _ => format!(" % {}", size(dimension)),
        };
        text.line(&format!("uint {} = {rest}{wrap};", index(dimension)));
        rest = format!("{rest} / {}", size(dimension));
    }
}

/// The argument of the parameter at a position.
struct Argument<'a> {
    position: usize,
    direction: Direction,
    differentiable: bool,
    form: &'a Form,
    parts: Parts,
}

impl Argument<'_> {
    /// Returns the dimension of the call that each leading dimension of the
    /// tensor is, when the argument is one.
    fn leading(&self) -> Option<&[usize]> {
        match self.form {
            Form::Absent | Form::Value => None,
            Form::Tensor { leading, .. } => Some(leading),
        }
    }

    /// Returns what [`Argument::leading`] returns for the gradient of the
    /// tensor, when the kernel uses it.
    fn gradient_leading(&self) -> Option<&[usize]> {
        match self.form {
            Form::Tensor {
                leading,
                gradient: true,
            } => Some(leading),
            Form::Absent | Form::Value | Form::Tensor { .. } => None,
        }
    }

    /// Returns the name of the pair of the value and the derivative.
    fn pair(&self) -> String {
        format!("slango_d{}", self.position)
    }
}

/// What a generated kernel does with a tensor.
#[derive(Clone, Copy)]
enum Access {
    Read,
    ReadWrite,
    /// Adds numbers of type `float` to its elements, as `uint` of the same
    /// bits, for which every device has atomic operations.
    Add,
}

/// The data of one slot, which a generated kernel declares.
struct Data<'a> {
    slot: Slot,
    parts: &'a Parts,
    /// The number of leading dimensions of the tensor and its access, or
    /// `None` for a plain value.
    tensor: Option<(usize, Access)>,
}

/// Returns the Slang text of the kernel that runs the function of
/// `signature`, which the module named `module` declares, or its backward
/// derivative, for the calls of `key`.
///
/// `groupshared` is the size in bytes of the groupshared memory that the
/// device allows, or `None` for a device that has none, whose threads run one
/// after another.
pub(super) fn generate(
    module: &str,
    signature: &Signature,
    key: &Key,
    groupshared: Option<u32>,
) -> String {
    let arguments: Vec<Argument<'_>> = signature
        .parameters
        .iter()
        .zip(&key.arguments)
        .enumerate()
        .map(|(position, (parameter, form))| Argument {
            position,
            direction: parameter.direction,
            differentiable: parameter.is_differentiable(),
            form,
            parts: Parts::of(&parameter.ty),
        })
        .collect();
    let mut text = Text::default();
    text.line(&format!("import \"{module}\";"));
    text.line("");
    match key.mode {
        Mode::Primal => write_primal(&mut text, signature, key, &arguments),
        Mode::Backward => write_backward(&mut text, signature, key, &arguments, groupshared),
    }
    text.lines
}

/// Writes the kernel that runs the function.
fn write_primal(text: &mut Text, signature: &Signature, key: &Key, arguments: &[Argument<'_>]) {
    let result = signature
        .result
        .as_ref()
        .filter(|_| key.result)
        .map(Parts::of);
    let mut data: Vec<Data<'_>> = arguments
        .iter()
        .map(|argument| Data {
            slot: Slot::Argument(argument.position),
            parts: &argument.parts,
            tensor: argument.leading().map(|leading| {
                let access = match argument.direction {
                    Direction::In => Access::Read,
                    Direction::Out | Direction::InOut => Access::ReadWrite,
                };
                (leading.len(), access)
            }),
        })
        .collect();
    data.extend(result.iter().map(|parts| Data {
        slot: Slot::Result,
        parts,
        tensor: Some((key.rank, Access::ReadWrite)),
    }));
    declare_data(text, key.rank, &data);
    open_entry_point(text, GroupIndex::Unused);
    text.line(&format!("if (slango_rest >= {COUNT})"));
    text.line("    return;");
    declare_indexes(text, key.rank);
    for argument in arguments {
        let (slot, parts) = (Slot::Argument(argument.position), &argument.parts);
        text.line("");
        if let Some(leading) = argument.leading() {
            parts.declare_position(text, slot, leading);
        }
        if argument.direction == Direction::Out {
            text.line(&format!("{};", parts.declaration(&slot.variable())));
        } else {
            parts.read(text, slot, argument.leading().map(<[usize]>::len));
        }
    }
    text.line("");
    let variables: Vec<String> = arguments
        .iter()
        .map(|argument| Slot::Argument(argument.position).variable())
        .collect();
    let call = format!("{}({})", signature.name, variables.join(", "));
    match &result {
        None => text.line(&format!("{call};")),
        Some(parts) => {
            let whole_call: Vec<usize> = (0..key.rank).collect();
            parts.declare_position(text, Slot::Result, &whole_call);
            if parts.dims().is_empty() {
                parts.write(text, Slot::Result, key.rank, &call);
            } else {
                let variable = Slot::Result.variable();
                text.line(&format!("{} = {call};", parts.declaration(&variable)));
                parts.write(text, Slot::Result, key.rank, &variable);
            }
        }
    }
    for argument in arguments {
        if let (Direction::Out | Direction::InOut, Some(leading)) =
            (argument.direction, argument.leading())
        {
            let slot = Slot::Argument(argument.position);
            argument
                .parts
                .write(text, slot, leading.len(), &slot.variable());
        }
    }
    text.close("}");
}

/// A gradient of an `in` parameter, to which the kernel adds.
struct Accumulated<'a> {
    slot: Slot,
    /// The dimension of the call that each leading dimension is.
    leading: &'a [usize],
    parts: &'a Parts,
    /// The name of the derivative that each thread adds.
    value: String,
    /// Whether the threads of a group first merge what they add to one place.
    ///
    /// Without that, all threads of a call can wait for each other at one
    /// place, such as at a weight that every element of the call reads.
    merged: bool,
}

/// Returns the gradients to which a kernel of `arguments` adds, where each
/// one that still fits into the groupshared memory is merged.
fn accumulated<'a>(
    arguments: &'a [Argument<'a>],
    groupshared: Option<u32>,
) -> Vec<Accumulated<'a>> {
    let mut left = groupshared.map_or(0, |size| size.min(GROUPSHARED_SIZE));
    arguments
        .iter()
        .filter(|argument| argument.direction == Direction::In)
        .filter_map(|argument| {
            let leading = argument.gradient_leading()?;
            let rest = argument
                .parts
                .groupshared_size()
                .and_then(|size| left.checked_sub(size));
            left = rest.unwrap_or(left);
            Some(Accumulated {
                slot: Slot::Gradient(argument.position),
                leading,
                parts: &argument.parts,
                value: format!("{}.d", argument.pair()),
                merged: rest.is_some(),
            })
        })
        .collect()
}

/// Writes the kernel that runs the backward derivative of the function.
fn write_backward(
    text: &mut Text,
    signature: &Signature,
    key: &Key,
    arguments: &[Argument<'_>],
    groupshared: Option<u32>,
) {
    let result = signature
        .result
        .as_ref()
        .filter(|result| result.is_differentiable())
        .map(Parts::of);
    let mut data: Vec<Data<'_>> = arguments.iter().flat_map(data_of_a_derivative).collect();
    data.extend(result.iter().filter(|_| key.result).map(|parts| Data {
        slot: Slot::Cotangent,
        parts,
        tensor: Some((key.rank, Access::Read)),
    }));
    declare_data(text, key.rank, &data);
    let accumulated = accumulated(arguments, groupshared);
    let merged: Vec<&Accumulated<'_>> = accumulated
        .iter()
        .filter(|gradient| gradient.merged)
        .collect();
    if !merged.is_empty() {
        text.line("");
    }
    for gradient in &merged {
        gradient.declare_groupshared(text);
    }
    for gradient in &accumulated {
        gradient.write_add(text, groupshared.is_some());
        if gradient.merged {
            gradient.write_merge(text);
        }
    }
    let group_index = if merged.is_empty() {
        GroupIndex::Unused
    } else {
        GroupIndex::Used
    };
    open_entry_point(text, group_index);
    for gradient in &merged {
        text.line(&format!(
            "slango_at_{}[slango_l] = {NO_POSITION};",
            gradient.slot.field()
        ));
    }
    text.open(&format!("if (slango_rest < {COUNT})"));
    write_derivative(text, signature, key, arguments, result.as_ref());
    for gradient in &accumulated {
        gradient.write_contribution(text);
    }
    text.close("}");
    if !merged.is_empty() {
        text.line("GroupMemoryBarrierWithGroupSync();");
    }
    for gradient in &merged {
        text.line(&format!(
            "slango_merge_{}(slango_l);",
            gradient.slot.field()
        ));
    }
    text.close("}");
}

/// Writes the statements that run the derivative for one element of the call,
/// where `result` is the return type when it is differentiable, and that
/// replace the gradients of the `inout` parameters.
fn write_derivative(
    text: &mut Text,
    signature: &Signature,
    key: &Key,
    arguments: &[Argument<'_>],
    result: Option<&Parts>,
) {
    declare_indexes(text, key.rank);
    let mut variables: Vec<String> = arguments
        .iter()
        .filter_map(|argument| argument.declare_for_a_derivative(text))
        .collect();
    text.line("");
    if let Some(parts) = result {
        if key.result {
            let whole_call: Vec<usize> = (0..key.rank).collect();
            parts.declare_position(text, Slot::Cotangent, &whole_call);
            parts.read(text, Slot::Cotangent, Some(key.rank));
        } else {
            parts.zero(text, Slot::Cotangent);
        }
        variables.push(Slot::Cotangent.variable());
        text.line("");
    }
    text.line(&format!(
        "bwd_diff({})({});",
        signature.name,
        variables.join(", ")
    ));
    text.line("");
    for argument in arguments {
        if let (Direction::InOut, Some(leading)) = (argument.direction, argument.gradient_leading())
        {
            let value = format!("{}.d", argument.pair());
            let slot = Slot::Gradient(argument.position);
            argument.parts.write(text, slot, leading.len(), &value);
        }
    }
}

/// Returns what a derivative declares for `argument`: its value, unless the
/// function only writes it, and its gradient.
fn data_of_a_derivative<'a>(argument: &'a Argument<'_>) -> impl Iterator<Item = Data<'a>> {
    let data = |slot, tensor| Data {
        slot,
        parts: &argument.parts,
        tensor,
    };
    let primal = (argument.direction != Direction::Out).then(|| {
        let tensor = argument
            .leading()
            .map(|leading| (leading.len(), Access::Read));
        data(Slot::Argument(argument.position), tensor)
    });
    let gradient = argument.gradient_leading().map(|leading| {
        let access = match argument.direction {
            Direction::In => Access::Add,
            Direction::Out => Access::Read,
            Direction::InOut => Access::ReadWrite,
        };
        let tensor = Some((leading.len(), access));
        data(Slot::Gradient(argument.position), tensor)
    });
    primal.into_iter().chain(gradient)
}

impl Argument<'_> {
    /// Declares the variables of the argument for one element of the call,
    /// and returns the name of the one that the derivative takes: a pair of
    /// the value and its derivative, the value of a parameter without a
    /// derivative, or the cotangent of an `out` parameter. The derivative
    /// takes nothing for an `out` parameter without one.
    fn declare_for_a_derivative(&self, text: &mut Text) -> Option<String> {
        let parts = &self.parts;
        let [primal, gradient] = [Slot::Argument, Slot::Gradient].map(|slot| slot(self.position));
        let is_out = self.direction == Direction::Out;
        if is_out && !self.differentiable {
            return None;
        }
        text.line("");
        if let Some(leading) = self.leading().filter(|_| !is_out) {
            parts.declare_position(text, primal, leading);
        }
        if let Some(leading) = self.gradient_leading() {
            parts.declare_position(text, gradient, leading);
        }
        if !is_out {
            parts.read(text, primal, self.leading().map(<[usize]>::len));
        }
        if !self.differentiable {
            return Some(primal.variable());
        }
        match self.gradient_leading() {
            Some(leading) if self.direction != Direction::In => {
                parts.read(text, gradient, Some(leading.len()));
            }
            _ => parts.zero(text, gradient),
        }
        if is_out {
            return Some(gradient.variable());
        }
        let pair = self.pair();
        text.line(&format!(
            "var {pair} = diffPair({}, {});",
            primal.variable(),
            gradient.variable()
        ));
        Some(pair)
    }
}

impl Accumulated<'_> {
    /// Returns the subscript that declares an array of the values of one
    /// element in row-major order, which is empty for a scalar.
    fn values(&self) -> String {
        let dims = self.parts.dims();
        if dims.is_empty() {
            String::new()
        } else {
            format!("[{}]", dims.iter().product::<usize>())
        }
    }

    /// Declares the position and the values that each thread of a group adds.
    fn declare_groupshared(&self, text: &mut Text) {
        let field = self.slot.field();
        let values = self.values();
        text.line(&format!(
            "groupshared uint slango_at_{field}[{GROUP_SIZE}];"
        ));
        text.line(&format!(
            "groupshared float slango_sum_{field}[{GROUP_SIZE}]{values};"
        ));
    }

    /// Writes the function that adds a number to one element of the gradient,
    /// while other threads can add to it when `concurrent` is set.
    fn write_add(&self, text: &mut Text, concurrent: bool) {
        let element = format!("{}[slango_at]", self.slot.buffer());
        text.line("");
        text.open(&format!(
            "void slango_add_{}(uint slango_at, float slango_value)",
            self.slot.field()
        ));
        if concurrent {
            text.line(&format!("uint slango_old = {element};"));
            text.open("for (;;)");
            text.line("uint slango_seen;");
            text.line(&format!(
                "InterlockedCompareExchange({element}, slango_old, asuint(asfloat(slango_old) + slango_value), slango_seen);"
            ));
            text.line("if (slango_seen == slango_old)");
            text.line("    break;");
            text.line("slango_old = slango_seen;");
            text.close("}");
        } else {
            text.line(&format!(
                "{element} = asuint(asfloat({element}) + slango_value);"
            ));
        }
        text.close("}");
    }

    /// Writes the function with which the first thread of a group that adds
    /// to a place adds what all threads of the group add there.
    fn write_merge(&self, text: &mut Text) {
        let field = self.slot.field();
        let dims = self.parts.dims();
        text.line("");
        text.open(&format!("void slango_merge_{field}(uint slango_l)"));
        text.line(&format!("uint slango_at = slango_at_{field}[slango_l];"));
        text.line(&format!("if (slango_at == {NO_POSITION})"));
        text.line("    return;");
        text.line("for (uint slango_k = 0; slango_k < slango_l; slango_k++)");
        text.line(&format!(
            "    if (slango_at_{field}[slango_k] == slango_at)"
        ));
        text.line("        return;");
        let values = self.values();
        let zero = if values.is_empty() { "0" } else { "{}" };
        text.line(&format!("float slango_sum{values} = {zero};"));
        text.open(&format!(
            "for (uint slango_k = slango_l; slango_k < {GROUP_SIZE}; slango_k++)"
        ));
        text.open(&format!("if (slango_at_{field}[slango_k] == slango_at)"));
        each_index(text, &dims, |text, indexes| {
            let value = flat_subscript(indexes, &dims);
            text.line(&format!(
                "slango_sum{value} += slango_sum_{field}[slango_k]{value};"
            ));
        });
        text.close("}");
        text.close("}");
        each_index(text, &dims, |text, indexes| {
            let value = flat_subscript(indexes, &dims);
            let steps = indexes.iter().enumerate().map(|(dimension, index)| {
                let stride = self.slot.stride(self.leading.len() + dimension);
                format!(" + {index} * {stride}")
            });
            let position: String = iter::once("slango_at".to_owned()).chain(steps).collect();
            text.line(&format!(
                "slango_add_{field}({position}, slango_sum{value});"
            ));
        });
        text.close("}");
    }

    /// Writes the statements that give what one element of the call adds to
    /// the merge of its group, or to the gradient itself without one.
    fn write_contribution(&self, text: &mut Text) {
        let field = self.slot.field();
        if !self.merged {
            let (leading, value) = (self.leading.len(), &self.value);
            self.parts
                .each_scalar(text, self.slot, leading, value, |position, scalar| {
                    format!("slango_add_{field}({position}, {scalar});")
                });
            return;
        }
        let dims = self.parts.dims();
        each_index(text, &dims, |text, indexes| {
            text.line(&format!(
                "slango_sum_{field}[slango_l]{} = {}{};",
                flat_subscript(indexes, &dims),
                self.value,
                subscripts(indexes)
            ));
        });
        text.line(&format!(
            "slango_at_{field}[slango_l] = slango_p{};",
            self.slot.suffix()
        ));
    }
}

/// Declares the structure of the plain data of a call of `rank` dimensions
/// and the buffers of the tensors.
fn declare_data(text: &mut Text, rank: usize, data: &[Data<'_>]) {
    text.open("struct slango_Arguments");
    text.line("uint count;");
    text.line("uint row;");
    for dimension in 0..rank {
        text.line(&format!("uint shape{dimension};"));
    }
    for Data {
        slot,
        parts,
        tensor,
    } in data
    {
        let field = slot.field();
        let Some((leading, _)) = tensor else {
            text.line(&format!("{};", parts.field(&field)));
            continue;
        };
        text.line(&format!("uint {field}_offset;"));
        for dimension in 0..leading + parts.dims().len() {
            text.line(&format!("uint {field}_stride{dimension};"));
        }
    }
    text.close("};");
    text.line("");
    text.line("ConstantBuffer<slango_Arguments> slango_arguments;");
    for Data {
        slot,
        parts,
        tensor,
    } in data
    {
        if let Some((_, access)) = tensor {
            let (kind, scalar) = match access {
                Access::Read => ("", parts.scalar),
                Access::ReadWrite => ("RW", parts.scalar),
                Access::Add => ("RW", Scalar::Uint32),
            };
            text.line(&format!(
                "{kind}StructuredBuffer<{}> {};",
                slang_scalar_name(scalar),
                slot.buffer()
            ));
        }
    }
}

/// Whether a generated kernel uses `slango_l`, the number of a thread in its
/// group.
#[derive(Clone, Copy)]
enum GroupIndex {
    Used,
    Unused,
}

/// Opens the entry point, which declares `slango_l` as `group_index` states,
/// and declares the number of the element of the call that a thread runs.
fn open_entry_point(text: &mut Text, group_index: GroupIndex) {
    let group_index = match group_index {
        GroupIndex::Used => ", uint slango_l : SV_GroupIndex",
        GroupIndex::Unused => "",
    };
    text.line("");
    text.line("[shader(\"compute\")]");
    text.line(&format!("[numthreads({GROUP_SIZE}, 1, 1)]"));
    text.open(&format!(
        "void {ENTRY_POINT}(uint3 slango_id : SV_DispatchThreadID{group_index})"
    ));
    text.line(&format!(
        "uint slango_rest = slango_id.y * {ROW} + slango_id.x;"
    ));
}

#[cfg(test)]
mod tests;

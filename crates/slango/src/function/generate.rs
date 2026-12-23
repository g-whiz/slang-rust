use std::iter;

use super::{Direction, Signature, ValueType};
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

/// How a call gives a parameter its argument.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Form {
    Value,
    /// A tensor, with the dimension of the call that each of its leading
    /// dimensions is.
    Tensor(Vec<usize>),
}

impl Form {
    /// Returns the dimension of the call that each leading dimension is.
    pub(super) fn leading(&self) -> &[usize] {
        match self {
            Self::Value => &[],
            Self::Tensor(leading) => leading,
        }
    }
}

/// Everything that the text of a generated kernel depends on and that can
/// differ between two calls of functions of one module, under which the
/// module keeps the kernel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    /// The name of the function.
    pub(super) function: String,
    /// The form of the argument of each parameter, in the order of the
    /// parameters.
    pub(super) arguments: Vec<Form>,
    /// The number of dimensions of the call.
    pub(super) rank: usize,
    /// Whether the call keeps the return value.
    pub(super) result: bool,
}

/// What a generated kernel holds data for: the parameter at a position, or
/// the return value.
#[derive(Clone, Copy, Debug)]
pub(super) enum Slot {
    Argument(usize),
    Result,
}

impl Slot {
    /// Returns the end of the name of each local variable of the slot.
    fn suffix(self) -> String {
        match self {
            Self::Argument(position) => position.to_string(),
            Self::Result => "r".to_owned(),
        }
    }

    /// Returns the name of the slot in the structure of the plain data.
    fn field(self) -> String {
        match self {
            Self::Argument(position) => format!("a{position}"),
            Self::Result => "r".to_owned(),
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
        format!("slango_{}", self.field())
    }

    /// Returns the name of the local variable that holds the value of the
    /// slot for one element of the call.
    fn variable(self) -> String {
        format!("slango_v{}", self.suffix())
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
        let indexes: Vec<String> = (0..self.lengths.len())
            .map(|dimension| format!("slango_k{dimension}"))
            .collect();
        for (index, length) in indexes.iter().zip(&self.lengths) {
            text.open(&format!(
                "for (uint {index} = 0; {index} < {length}; {index}++)"
            ));
        }
        body(text, &subscripts(&indexes));
        for _ in &self.lengths {
            text.close("}");
        }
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

    /// Declares the variable of `slot` with the value of its argument, which
    /// has the form `form`.
    fn read(&self, text: &mut Text, slot: Slot, form: &Form) {
        let variable = slot.variable();
        let mut declared = self.declaration(&variable);
        if !self.lengths.is_empty() {
            text.line(&format!("{declared};"));
        }
        self.each_element(text, |text, subscripts| {
            let value = match form {
                Form::Value => self.expression_of_field(&format!("{}{subscripts}", slot.value())),
                Form::Tensor(leading) => {
                    let base = self.element_position(text, slot, leading.len());
                    self.expression_of_tensor(slot, &base)
                }
            };
            if !self.lengths.is_empty() {
                declared = format!("{variable}{subscripts}");
            }
            text.line(&format!("{declared} = {value};"));
        });
    }

    /// Writes `value` into the tensor of `slot`, which has `leading` leading
    /// dimensions.
    fn write(&self, text: &mut Text, slot: Slot, leading: usize, value: &str) {
        let buffer = slot.buffer();
        self.each_element(text, |text, subscripts| {
            let base = self.element_position(text, slot, leading);
            for (component, position) in self.components(slot, &base) {
                text.line(&format!(
                    "{buffer}[{position}] = {value}{subscripts}{component};"
                ));
            }
        });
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

/// Returns the Slang text of the kernel that calls the function of
/// `signature`, which the module named `module` declares, for the calls of
/// `key`.
pub(super) fn generate(module: &str, signature: &Signature, key: &Key) -> String {
    let parameters: Vec<(Slot, Direction, &Form, Parts)> = signature
        .parameters
        .iter()
        .zip(&key.arguments)
        .enumerate()
        .map(|(position, (parameter, form))| {
            (
                Slot::Argument(position),
                parameter.direction,
                form,
                Parts::of(&parameter.ty),
            )
        })
        .collect();
    let result = signature
        .result
        .as_ref()
        .filter(|_| key.result)
        .map(Parts::of);
    let whole_call: Vec<usize> = (0..key.rank).collect();
    let mut text = Text::default();
    text.line(&format!("import \"{module}\";"));
    text.line("");
    text.open("struct slango_Arguments");
    text.line("uint count;");
    text.line("uint row;");
    for dimension in 0..key.rank {
        text.line(&format!("uint shape{dimension};"));
    }
    for (slot, _, form, parts) in &parameters {
        match form {
            Form::Value => text.line(&format!("{};", parts.field(&slot.field()))),
            Form::Tensor(leading) => {
                declare_tensor_fields(&mut text, *slot, leading.len(), parts);
            }
        }
    }
    if let Some(parts) = &result {
        declare_tensor_fields(&mut text, Slot::Result, key.rank, parts);
    }
    text.close("};");
    text.line("");
    text.line("ConstantBuffer<slango_Arguments> slango_arguments;");
    for (slot, direction, form, parts) in &parameters {
        if let Form::Tensor(_) = form {
            declare_buffer(&mut text, *slot, parts, *direction != Direction::In);
        }
    }
    if let Some(parts) = &result {
        declare_buffer(&mut text, Slot::Result, parts, true);
    }
    text.line("");
    text.line("[shader(\"compute\")]");
    text.line(&format!("[numthreads({GROUP_SIZE}, 1, 1)]"));
    text.open(&format!(
        "void {ENTRY_POINT}(uint3 slango_id : SV_DispatchThreadID)"
    ));
    text.line(&format!(
        "uint slango_rest = slango_id.y * {ROW} + slango_id.x;"
    ));
    text.line(&format!("if (slango_rest >= {COUNT})"));
    text.line("    return;");
    declare_indexes(&mut text, key.rank);
    for (slot, direction, form, parts) in &parameters {
        text.line("");
        if let Form::Tensor(leading) = form {
            parts.declare_position(&mut text, *slot, leading);
        }
        if *direction == Direction::Out {
            text.line(&format!("{};", parts.declaration(&slot.variable())));
        } else {
            parts.read(&mut text, *slot, form);
        }
    }
    text.line("");
    let variables: Vec<String> = parameters
        .iter()
        .map(|(slot, ..)| slot.variable())
        .collect();
    let call = format!("{}({})", signature.name, variables.join(", "));
    match &result {
        None => text.line(&format!("{call};")),
        Some(parts) => {
            parts.declare_position(&mut text, Slot::Result, &whole_call);
            if parts.lengths.is_empty() && matches!(parts.leaf, Leaf::Scalar) {
                parts.write(&mut text, Slot::Result, key.rank, &call);
            } else {
                let variable = Slot::Result.variable();
                text.line(&format!("{} = {call};", parts.declaration(&variable)));
                parts.write(&mut text, Slot::Result, key.rank, &variable);
            }
        }
    }
    for (slot, direction, form, parts) in &parameters {
        if *direction != Direction::In {
            parts.write(&mut text, *slot, form.leading().len(), &slot.variable());
        }
    }
    text.close("}");
    text.lines
}

/// Declares the offset and the strides of the tensor of `slot`, which has
/// `leading` leading dimensions and then those of `parts`.
fn declare_tensor_fields(text: &mut Text, slot: Slot, leading: usize, parts: &Parts) {
    let field = slot.field();
    text.line(&format!("uint {field}_offset;"));
    for dimension in 0..leading + parts.dims().len() {
        text.line(&format!("uint {field}_stride{dimension};"));
    }
}

fn declare_buffer(text: &mut Text, slot: Slot, parts: &Parts, written: bool) {
    let access = if written { "RW" } else { "" };
    text.line(&format!(
        "{access}StructuredBuffer<{}> {};",
        slang_scalar_name(parts.scalar),
        slot.buffer()
    ));
}

#[cfg(test)]
mod tests;

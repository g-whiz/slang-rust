use std::fmt::Display;

use super::{Direction, Signature, ValueType};
use crate::layout::{Scalar, slang_scalar_name, slang_type};

/// The name of the entry point of every generated kernel.
pub(super) const ENTRY_POINT: &str = "slango_main";

/// The path of the number of elements that a call runs.
pub(super) const COUNT: &str = "slango_arguments.count";

/// The path of the number of threads along the first axis of the dispatch.
pub(super) const ROW: &str = "slango_arguments.row";

/// The number of threads along the first axis of a thread group, which has
/// one thread along each other axis.
pub(super) const GROUP_SIZE: u32 = 64;

/// How a call gives a parameter its argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Form {
    Value,
    Tensor,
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

    /// Returns the path of the strides of the tensor of the slot, which has
    /// one stride for each dimension.
    pub(super) fn strides(self) -> String {
        format!("{}_strides", self.value())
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
    lengths: Vec<u64>,
    leaf: Leaf,
}

#[derive(Clone, Copy)]
enum Leaf {
    Scalar,
    Vector(u32),
    Matrix(u32, u32),
}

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
    /// array to the columns of a matrix. A length past [`usize`] becomes the
    /// largest one, which no tensor and no value has.
    pub(super) fn dims(&self) -> Vec<usize> {
        let leaf = match self.leaf {
            Leaf::Scalar => [None, None],
            Leaf::Vector(length) => [Some(length), None],
            Leaf::Matrix(rows, columns) => [Some(rows), Some(columns)],
        };
        self.lengths
            .iter()
            .copied()
            .chain(leaf.into_iter().flatten().map(u64::from))
            .map(|size| usize::try_from(size).unwrap_or(usize::MAX))
            .collect()
    }

    /// Returns the Slang name of the type, such as `float3[4]`.
    pub(super) fn name(&self) -> String {
        format!("{}{}", self.leaf_name(), subscripts(&self.lengths))
    }

    /// Returns the Slang name of the scalar, vector, or matrix.
    fn leaf_name(&self) -> String {
        match self.leaf {
            Leaf::Scalar => slang_scalar_name(self.scalar).to_owned(),
            Leaf::Vector(length) => vector_name(self.scalar, length),
            Leaf::Matrix(rows, columns) => {
                format!("{}{rows}x{columns}", slang_scalar_name(self.scalar))
            }
        }
    }

    /// Returns the declaration of a variable of the type with the name
    /// `name`.
    fn declaration(&self, name: &str) -> String {
        format!("{} {name}{}", self.leaf_name(), subscripts(&self.lengths))
    }

    /// Returns the declaration of a field that carries a plain value of the
    /// type in a constant buffer, with a `uint` for a `bool` and the array of
    /// its rows for a matrix, which every backend reads there.
    fn field(&self, name: &str) -> String {
        let (ty, rows) = match self.leaf {
            Leaf::Scalar if self.scalar == Scalar::Bool => ("uint".to_owned(), None),
            Leaf::Scalar | Leaf::Vector(_) => (self.leaf_name(), None),
            Leaf::Matrix(rows, columns) => {
                (vector_name(self.scalar, columns), Some(u64::from(rows)))
            }
        };
        let lengths: Vec<u64> = self.lengths.iter().copied().chain(rows).collect();
        format!("{ty} {name}{}", subscripts(&lengths))
    }

    /// Returns the expression of the scalar, vector, or matrix that the plain
    /// value at `path` holds.
    fn expression_of_field(&self, path: &str) -> String {
        match self.leaf {
            Leaf::Scalar if self.scalar == Scalar::Bool => format!("{path} != 0"),
            Leaf::Scalar | Leaf::Vector(_) => path.to_owned(),
            Leaf::Matrix(rows, _) => {
                let rows: Vec<String> = (0..rows).map(|row| format!("{path}[{row}]")).collect();
                format!("{}({})", self.leaf_name(), rows.join(", "))
            }
        }
    }

    /// Returns, for each scalar of the leaf in row-major order, its
    /// subscripts in a value and its position after `base`, the position of
    /// the first one, for the tensor of `slot`.
    fn components(&self, slot: Slot, base: &str) -> Vec<(String, String)> {
        let suffix = slot.suffix();
        let term = |index: u32, stride: &str| match index {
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

    /// Declares the position of the first scalar of the tensor of `slot` and
    /// the strides of its vector or matrix.
    fn declare_position(&self, text: &mut Text, slot: Slot) {
        let suffix = slot.suffix();
        text.line(&format!("uint slango_p{suffix} = {};", slot.offset()));
        let strides: &[&str] = match self.leaf {
            Leaf::Scalar => &[],
            Leaf::Vector(_) => &["s"],
            Leaf::Matrix(..) => &["w", "s"],
        };
        for (dimension, stride) in (self.lengths.len()..).zip(strides) {
            text.line(&format!(
                "uint slango_{stride}{suffix} = {}[{dimension}];",
                slot.strides()
            ));
        }
    }

    /// Returns the name of the position of the first scalar of the array
    /// element of the loops of [`Parts::each_element`], which it declares, or
    /// that of the whole value when the type is no array.
    fn element_position(&self, text: &mut Text, slot: Slot) -> String {
        let suffix = slot.suffix();
        let start = format!("slango_p{suffix}");
        if self.lengths.is_empty() {
            return start;
        }
        let strides = slot.strides();
        let terms: Vec<String> = (0..self.lengths.len())
            .map(|dimension| format!("slango_k{dimension} * {strides}[{dimension}]"))
            .collect();
        let name = format!("slango_e{suffix}");
        text.line(&format!("uint {name} = {start} + {};", terms.join(" + ")));
        name
    }

    /// Declares the variable of `slot` with the value of its argument, which
    /// has the form `form`.
    fn read(&self, text: &mut Text, slot: Slot, form: Form) {
        let variable = slot.variable();
        let mut declared = self.declaration(&variable);
        if !self.lengths.is_empty() {
            text.line(&format!("{declared};"));
        }
        self.each_element(text, |text, subscripts| {
            let value = match form {
                Form::Value => self.expression_of_field(&format!("{}{subscripts}", slot.value())),
                Form::Tensor => {
                    let base = self.element_position(text, slot);
                    self.expression_of_tensor(slot, &base)
                }
            };
            if !self.lengths.is_empty() {
                declared = format!("{variable}{subscripts}");
            }
            text.line(&format!("{declared} = {value};"));
        });
    }

    /// Writes `value` into the tensor of `slot`.
    fn write(&self, text: &mut Text, slot: Slot, value: &str) {
        let buffer = slot.buffer();
        self.each_element(text, |text, subscripts| {
            let base = self.element_position(text, slot);
            for (component, position) in self.components(slot, &base) {
                text.line(&format!(
                    "{buffer}[{position}] = {value}{subscripts}{component};"
                ));
            }
        });
    }
}

/// Returns the Slang name of a vector, which has a short form only from two
/// components on.
fn vector_name(scalar: Scalar, length: u32) -> String {
    if length == 1 {
        return format!("vector<{}, 1>", slang_scalar_name(scalar));
    }
    slang_type(scalar, length)
}

fn subscripts<T: Display>(indexes: &[T]) -> String {
    let subscripts: Vec<String> = indexes.iter().map(|index| format!("[{index}]")).collect();
    subscripts.concat()
}

/// Returns the Slang text of the kernel that calls the function of
/// `signature`, which the module named `module` declares, for the calls of
/// `key`.
pub(super) fn generate(module: &str, signature: &Signature, key: &Key) -> String {
    let parameters: Vec<(Slot, Direction, Form, Parts)> = signature
        .parameters
        .iter()
        .zip(&key.arguments)
        .enumerate()
        .map(|(position, (parameter, form))| {
            (
                Slot::Argument(position),
                parameter.direction,
                *form,
                Parts::of(&parameter.ty),
            )
        })
        .collect();
    let result = signature
        .result
        .as_ref()
        .filter(|_| key.result)
        .map(Parts::of);
    let mut text = Text::default();
    text.line(&format!("import \"{module}\";"));
    text.line("");
    text.open("struct slango_Arguments");
    text.line("uint count;");
    text.line("uint row;");
    for (slot, _, form, parts) in &parameters {
        match form {
            Form::Value => text.line(&format!("{};", parts.field(&slot.field()))),
            Form::Tensor => declare_tensor_fields(&mut text, *slot, parts),
        }
    }
    if let Some(parts) = &result {
        declare_tensor_fields(&mut text, Slot::Result, parts);
    }
    text.close("};");
    text.line("");
    text.line("ConstantBuffer<slango_Arguments> slango_arguments;");
    for (slot, direction, form, parts) in &parameters {
        if *form == Form::Tensor {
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
    for (slot, direction, form, parts) in &parameters {
        text.line("");
        if *form == Form::Tensor {
            parts.declare_position(&mut text, *slot);
        }
        if *direction == Direction::Out {
            text.line(&format!("{};", parts.declaration(&slot.variable())));
        } else {
            parts.read(&mut text, *slot, *form);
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
            parts.declare_position(&mut text, Slot::Result);
            if parts.lengths.is_empty() && matches!(parts.leaf, Leaf::Scalar) {
                parts.write(&mut text, Slot::Result, &call);
            } else {
                let variable = Slot::Result.variable();
                text.line(&format!("{} = {call};", parts.declaration(&variable)));
                parts.write(&mut text, Slot::Result, &variable);
            }
        }
    }
    for (slot, direction, _, parts) in &parameters {
        if *direction != Direction::In {
            parts.write(&mut text, *slot, &slot.variable());
        }
    }
    text.close("}");
    text.lines
}

fn declare_tensor_fields(text: &mut Text, slot: Slot, parts: &Parts) {
    let field = slot.field();
    text.line(&format!("uint {field}_offset;"));
    let rank = parts.dims().len();
    if rank > 0 {
        text.line(&format!("uint {field}_strides[{rank}];"));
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

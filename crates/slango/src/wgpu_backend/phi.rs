use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

const MAGIC: u32 = 0x0723_0203;
const HEADER_WORDS: usize = 5;
const BOUND: usize = 3;
const FUNCTION_STORAGE: u32 = 7;

/// The opcodes of SPIR-V that the rewrite reads or writes.
mod op {
    pub(super) const UNDEF: u32 = 1;
    pub(super) const TYPE_BOOL: u32 = 20;
    pub(super) const TYPE_MATRIX: u32 = 24;
    pub(super) const TYPE_ARRAY: u32 = 28;
    pub(super) const TYPE_STRUCT: u32 = 30;
    pub(super) const TYPE_POINTER: u32 = 32;
    pub(super) const CONSTANT_TRUE: u32 = 41;
    pub(super) const SPEC_CONSTANT_OP: u32 = 52;
    pub(super) const FUNCTION: u32 = 54;
    pub(super) const FUNCTION_END: u32 = 56;
    pub(super) const VARIABLE: u32 = 59;
    pub(super) const LOAD: u32 = 61;
    pub(super) const STORE: u32 = 62;
    pub(super) const PHI: u32 = 245;
    pub(super) const LOOP_MERGE: u32 = 246;
    pub(super) const SELECTION_MERGE: u32 = 247;
    pub(super) const LABEL: u32 = 248;
    pub(super) const BRANCH: u32 = 249;
    pub(super) const SWITCH: u32 = 251;
}

/// Returns the SPIR-V module `spirv` with a variable of the function in the
/// place of each `OpPhi`, which takes its value from the block that control
/// comes from.
///
/// The HLSL and the Metal code that naga writes for a loop can compute the
/// next value of a phi after the loop has changed what that value depends
/// on, which gives a wrong value. A variable keeps the value that the loop
/// stored.
///
/// A phi stays when a variable of a function cannot hold its type, such as a
/// pointer, an image, or a structure that contains one. The whole module
/// stays as it is when it has no phi to replace or is not well formed, so
/// that wgpu reports what is wrong with it.
pub(super) fn without_phis(spirv: Cow<'_, [u32]>) -> Cow<'_, [u32]> {
    match rewritten(&spirv) {
        Some(words) => Cow::Owned(words),
        None => spirv,
    }
}

/// One instruction, whose first word holds its length and its opcode.
#[derive(Clone, Copy)]
struct Instruction<'a>(&'a [u32]);

impl Instruction<'_> {
    fn opcode(self) -> Option<u32> {
        self.word(0).map(|word| word & 0xffff)
    }

    fn is(self, opcode: u32) -> bool {
        self.opcode() == Some(opcode)
    }

    fn word(self, index: usize) -> Option<u32> {
        self.0.get(index).copied()
    }

    /// The type and the identifier of the result, if the instruction has
    /// both. An instruction without a result can return two other words.
    fn typed_result(self) -> Option<(u32, u32)> {
        Some((self.word(1)?, self.word(2)?))
    }
}

/// Splits the words after the header into instructions, or returns `None`
/// when a length does not fit.
fn instructions(mut words: &[u32]) -> Option<Vec<Instruction<'_>>> {
    let mut instructions = Vec::new();
    while let Some(first) = words.first() {
        let length = usize::try_from(first >> 16).ok()?;
        let (instruction, rest) = words.split_at_checked(length)?;
        if instruction.is_empty() {
            return None;
        }
        instructions.push(Instruction(instruction));
        words = rest;
    }
    Some(instructions)
}

fn rewritten(spirv: &[u32]) -> Option<Vec<u32>> {
    let (header, body) = spirv.split_at_checked(HEADER_WORDS)?;
    if header.first() != Some(&MAGIC) {
        return None;
    }
    let instructions = instructions(body)?;
    if !instructions
        .iter()
        .any(|instruction| instruction.is(op::PHI))
    {
        return None;
    }
    let first_function = instructions
        .iter()
        .position(|instruction| instruction.is(op::FUNCTION))?;
    let (declarations, functions) = instructions.split_at_checked(first_function)?;
    let mut module = Module::read(declarations, *header.get(BOUND)?)?;
    let mut code = Vec::new();
    for function in functions.split_inclusive(|instruction| instruction.is(op::FUNCTION_END)) {
        module.rewrite(function, &mut code)?;
    }
    if !module.replaced {
        return None;
    }
    let mut words = header.to_vec();
    *words.get_mut(BOUND)? = module.bound;
    for declaration in declarations {
        words.extend_from_slice(declaration.0);
    }
    words.extend(module.new_types);
    words.extend(code);
    Some(words)
}

/// What the rewrite of a function needs from the whole module.
struct Module {
    /// The first identifier that the module does not use.
    bound: u32,
    /// The types that a variable of a function can hold.
    storable: HashSet<u32>,
    /// The constants, which every block can use.
    constants: HashSet<u32>,
    /// The pointer type of a variable of a function, by the type that the
    /// variable holds.
    pointers: HashMap<u32, u32>,
    /// The declarations of the pointer types that the module lacked.
    new_types: Vec<u32>,
    replaced: bool,
}

/// What a predecessor of the block of a phi assigns at its end.
struct Assignment {
    type_id: u32,
    source: u32,
    variable: u32,
}

/// The variables of one function.
#[derive(Default)]
struct Variables {
    declarations: Vec<u32>,
    /// The variable of each replaced phi.
    of_phis: HashMap<u32, u32>,
    /// The type and the variable of each value that a replaced phi takes and
    /// that is no constant.
    of_sources: HashMap<u32, (u32, u32)>,
    /// The assignments of each predecessor.
    assignments: HashMap<u32, Vec<Assignment>>,
}

impl Module {
    fn read(declarations: &[Instruction<'_>], bound: u32) -> Option<Self> {
        let mut module = Self {
            bound,
            storable: HashSet::new(),
            constants: HashSet::new(),
            pointers: HashMap::new(),
            new_types: Vec::new(),
            replaced: false,
        };
        for declaration in declarations {
            match declaration.opcode()? {
                op::TYPE_BOOL..=op::TYPE_MATRIX => {
                    module.storable.insert(declaration.word(1)?);
                }
                op::TYPE_ARRAY => {
                    if module.storable.contains(&declaration.word(2)?) {
                        module.storable.insert(declaration.word(1)?);
                    }
                }
                op::TYPE_STRUCT => {
                    let members = declaration.0.get(2..)?;
                    if members
                        .iter()
                        .all(|member| module.storable.contains(member))
                    {
                        module.storable.insert(declaration.word(1)?);
                    }
                }
                op::TYPE_POINTER if declaration.word(2)? == FUNCTION_STORAGE => {
                    module
                        .pointers
                        .insert(declaration.word(3)?, declaration.word(1)?);
                }
                op::UNDEF | op::CONSTANT_TRUE..=op::SPEC_CONSTANT_OP => {
                    module.constants.insert(declaration.word(2)?);
                }
                _ => {}
            }
        }
        Some(module)
    }

    fn new_id(&mut self) -> Option<u32> {
        let id = self.bound;
        self.bound = id.checked_add(1)?;
        Some(id)
    }

    /// Returns the type of a pointer to a variable of a function that holds
    /// a value of `type_id`, and declares it when the module lacks it.
    fn pointer(&mut self, type_id: u32) -> Option<u32> {
        if let Some(&pointer) = self.pointers.get(&type_id) {
            return Some(pointer);
        }
        let pointer = self.new_id()?;
        self.new_types.extend([
            4 << 16 | op::TYPE_POINTER,
            pointer,
            FUNCTION_STORAGE,
            type_id,
        ]);
        self.pointers.insert(type_id, pointer);
        Some(pointer)
    }

    fn declare_variable(&mut self, type_id: u32, declarations: &mut Vec<u32>) -> Option<u32> {
        let pointer = self.pointer(type_id)?;
        let variable = self.new_id()?;
        declarations.extend([4 << 16 | op::VARIABLE, pointer, variable, FUNCTION_STORAGE]);
        Some(variable)
    }

    /// Gives each phi of `function` that can be replaced a variable, and
    /// each value that such a phi takes another one.
    fn variables(&mut self, function: &[Instruction<'_>]) -> Option<Variables> {
        let mut variables = Variables::default();
        for phi in function
            .iter()
            .filter(|instruction| instruction.is(op::PHI))
        {
            let (type_id, id) = phi.typed_result()?;
            if !self.storable.contains(&type_id) {
                continue;
            }
            let variable = self.declare_variable(type_id, &mut variables.declarations)?;
            variables.of_phis.insert(id, variable);
            for pair in phi.0.get(3..)?.chunks(2) {
                let &[source, predecessor] = pair else {
                    return None;
                };
                variables
                    .assignments
                    .entry(predecessor)
                    .or_default()
                    .push(Assignment {
                        type_id,
                        source,
                        variable,
                    });
                if !self.constants.contains(&source) && !variables.of_sources.contains_key(&source)
                {
                    let spill = self.declare_variable(type_id, &mut variables.declarations)?;
                    variables.of_sources.insert(source, (type_id, spill));
                }
            }
        }
        Some(variables)
    }

    /// Appends `function` without the phis that variables can replace.
    ///
    /// Each value that a phi takes goes into a variable of its own where it
    /// is computed. At its end, a predecessor copies that variable into the
    /// variable of the phi, which the block of the phi loads. A value that is
    /// itself a phi has both variables, so phis that swap their values stay
    /// right.
    fn rewrite(&mut self, function: &[Instruction<'_>], code: &mut Vec<u32>) -> Option<()> {
        let mut variables = self.variables(function)?;
        self.replaced |= !variables.of_phis.is_empty();
        let mut unstored: HashSet<u32> = variables.of_sources.keys().copied().collect();
        let mut store = |instruction: &Instruction<'_>, code: &mut Vec<u32>| {
            if let Some((type_id, id)) = instruction.typed_result()
                && let Some(&(expected, spill)) = variables.of_sources.get(&id)
                && type_id == expected
                && unstored.remove(&id)
            {
                code.extend([3 << 16 | op::STORE, spill, id]);
            }
        };

        let mut blocks = function.chunk_by(|_, next| !next.is(op::LABEL)).peekable();
        let mut after_leading = Vec::new();
        if let Some(signature) =
            blocks.next_if(|block| block.first().is_some_and(|first| !first.is(op::LABEL)))
        {
            for instruction in signature {
                code.extend_from_slice(instruction.0);
                store(instruction, &mut after_leading);
            }
        }
        for block in blocks {
            let (label, rest) = block.split_first()?;
            let leading = rest
                .iter()
                .rposition(|instruction| instruction.is(op::PHI) || instruction.is(op::VARIABLE))
                .map_or(0, |last| last + 1);
            let (leading, rest) = rest.split_at_checked(leading)?;
            code.extend_from_slice(label.0);
            code.append(&mut variables.declarations);
            let mut loads = Vec::new();
            for instruction in leading {
                let phi = instruction
                    .typed_result()
                    .filter(|_| instruction.is(op::PHI))
                    .and_then(|(type_id, id)| Some((type_id, id, *variables.of_phis.get(&id)?)));
                match phi {
                    Some((type_id, id, variable)) => {
                        loads.extend([4 << 16 | op::LOAD, type_id, id, variable]);
                    }
                    None => code.extend_from_slice(instruction.0),
                }
                store(instruction, &mut after_leading);
            }
            code.append(&mut loads);
            code.append(&mut after_leading);

            let assignments = variables.assignments.remove(&label.word(1)?);
            let end = match &assignments {
                Some(_) => end_of_code(rest)?,
                None => rest.len(),
            };
            let (computation, end) = rest.split_at_checked(end)?;
            for instruction in computation {
                code.extend_from_slice(instruction.0);
                store(instruction, code);
            }
            for assignment in assignments.unwrap_or_default() {
                let value = match variables.of_sources.get(&assignment.source) {
                    Some(&(_, spill)) => {
                        let value = self.new_id()?;
                        code.extend([4 << 16 | op::LOAD, assignment.type_id, value, spill]);
                        value
                    }
                    None => assignment.source,
                };
                code.extend([3 << 16 | op::STORE, assignment.variable, value]);
            }
            for instruction in end {
                code.extend_from_slice(instruction.0);
            }
        }
        (unstored.is_empty() && variables.assignments.is_empty()).then_some(())
    }
}

/// Returns the position in a block, after its leading phis and variables, of
/// the branch at its end, or of the merge instruction that must stay before
/// that branch.
fn end_of_code(block: &[Instruction<'_>]) -> Option<usize> {
    let branch = block.iter().rposition(|instruction| {
        instruction
            .opcode()
            .is_some_and(|opcode| (op::BRANCH..=op::SWITCH).contains(&opcode))
    })?;
    let merge = branch.checked_sub(1).filter(|&before| {
        block.get(before).is_some_and(|instruction| {
            instruction.is(op::LOOP_MERGE) || instruction.is(op::SELECTION_MERGE)
        })
    });
    Some(merge.unwrap_or(branch))
}

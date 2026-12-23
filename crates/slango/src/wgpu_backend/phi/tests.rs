//! The tests of the rewrite on small modules. An interpreter runs the one
//! function of a module before and after the rewrite.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use super::{Instruction, instructions, without_phis};

const TYPE_VOID: u32 = 19;
const TYPE_INT: u32 = 21;
const TYPE_IMAGE: u32 = 25;
const TYPE_SAMPLER: u32 = 26;
const TYPE_SAMPLED_IMAGE: u32 = 27;
const TYPE_ACCELERATION_STRUCTURE: u32 = 5341;
const TYPE_RAY_QUERY: u32 = 4472;
const CONSTANT: u32 = 43;
const PARAMETER: u32 = 55;
const LINE: u32 = 8;
const ADD: u32 = 128;
const MULTIPLY: u32 = 132;
const LESS: u32 = 176;
const RETURN_VALUE: u32 = 254;
const BRANCH_CONDITIONAL: u32 = 250;
const UNIFORM_CONSTANT: u32 = 0;

const UINT: u32 = 1;
const BOOL: u32 = 2;
const FUNCTION: u32 = 3;
/// The type of a phi of a test that the rewrite leaves alone.
const OTHER: u32 = 5;
const INPUT: u32 = 6;
/// The constant `n` has the identifier `ZERO + n`, up to 9.
const ZERO: u32 = 10;
const BOUND: u32 = 500;

fn append(words: &mut Vec<u32>, opcode: u32, operands: &[u32]) {
    let length = u32::try_from(operands.len() + 1).expect("a short instruction");
    words.push(length << 16 | opcode);
    words.extend_from_slice(operands);
}

/// Returns a module with the declarations `types` and one function from an
/// integer, `INPUT`, to an integer, whose blocks are `code`.
fn module_with(types: &[(u32, &[u32])], code: &[(u32, &[u32])]) -> Vec<u32> {
    let mut words = vec![super::MAGIC, 0x0001_0300, 0, BOUND, 0];
    append(&mut words, TYPE_INT, &[UINT, 32, 0]);
    append(&mut words, super::op::TYPE_BOOL, &[BOOL]);
    for value in 0..10 {
        append(&mut words, CONSTANT, &[UINT, ZERO + value, value]);
    }
    for (opcode, operands) in types {
        append(&mut words, *opcode, operands);
    }
    append(&mut words, super::op::FUNCTION, &[UINT, FUNCTION, 0, 7]);
    append(&mut words, PARAMETER, &[UINT, INPUT]);
    for (opcode, operands) in code {
        append(&mut words, *opcode, operands);
    }
    append(&mut words, super::op::FUNCTION_END, &[]);
    words
}

fn module(code: &[(u32, &[u32])]) -> Vec<u32> {
    module_with(&[], code)
}

fn read(words: &[u32]) -> Vec<Instruction<'_>> {
    instructions(&words[super::HEADER_WORDS..]).expect("whole instructions")
}

fn count(words: &[u32], opcode: u32) -> usize {
    read(words)
        .iter()
        .filter(|instruction| instruction.is(opcode))
        .count()
}

/// Runs the function of a module with `input`. An undefined value is
/// 0xdead, and so is a variable before its first store.
fn run(words: &[u32], input: u32) -> u32 {
    const UNDEFINED: u32 = 0xdead;
    let instructions = read(words);
    let mut values = BTreeMap::from([(INPUT, input)]);
    let mut memory = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for (at, instruction) in instructions.iter().enumerate() {
        match (instruction.opcode(), instruction.0) {
            (Some(CONSTANT), &[_, _, id, value]) => {
                values.insert(id, value);
            }
            (Some(super::op::UNDEF), &[_, _, id]) => {
                values.insert(id, UNDEFINED);
            }
            (Some(super::op::LABEL), &[_, id]) => {
                labels.insert(id, at);
            }
            _ => {}
        }
    }
    let mut at = instructions
        .iter()
        .position(|instruction| instruction.is(super::op::LABEL))
        .expect("a block");
    let mut block = 0;
    for _ in 0..10_000 {
        let instruction = instructions[at];
        let opcode = instruction.opcode().expect("an opcode");
        at += 1;
        let target = match (opcode, &instruction.0[1..]) {
            (super::op::LABEL, &[id]) => {
                let previous = block;
                block = id;
                let phis: Vec<(u32, u32)> = instructions[at..]
                    .iter()
                    .take_while(|next| next.is(super::op::PHI) || next.is(LINE))
                    .filter(|next| next.is(super::op::PHI))
                    .map(|phi| {
                        let pair = phi.0[3..]
                            .chunks(2)
                            .find(|pair| pair[1] == previous)
                            .expect("a value for the predecessor");
                        (phi.0[2], values[&pair[0]])
                    })
                    .collect();
                values.extend(phis);
                None
            }
            (super::op::LOAD, &[_, id, variable]) => {
                values.insert(id, memory.get(&variable).copied().unwrap_or(UNDEFINED));
                None
            }
            (super::op::STORE, &[variable, id]) => {
                memory.insert(variable, values[&id]);
                None
            }
            (ADD | MULTIPLY | LESS, &[_, id, left, right]) => {
                let (left, right) = (values[&left], values[&right]);
                let value = match opcode {
                    ADD => left.wrapping_add(right),
                    MULTIPLY => left.wrapping_mul(right),
                    _ => u32::from(left < right),
                };
                values.insert(id, value);
                None
            }
            (super::op::BRANCH, &[label]) => Some(label),
            (BRANCH_CONDITIONAL, &[condition, yes, no]) => {
                Some(if values[&condition] == 1 { yes } else { no })
            }
            (super::op::SWITCH, &[selector, default, ref cases @ ..]) => Some(
                cases
                    .chunks(2)
                    .find(|case| case[0] == values[&selector])
                    .map_or(default, |case| case[1]),
            ),
            (RETURN_VALUE, &[id]) => return values[&id],
            _ => None,
        };
        if let Some(label) = target {
            at = labels[&label];
        }
    }
    panic!("the function does not return");
}

/// Asserts that every identifier has one definition below the bound, that
/// the variables of the function start its first block, and that a branch
/// follows each merge instruction.
fn assert_well_formed(words: &[u32]) {
    let bound = words[super::BOUND];
    let mut defined = HashSet::new();
    let (mut in_block, mut after_variables) = (false, false);
    let mut after_merge = false;
    for instruction in read(words) {
        let opcode = instruction.opcode().expect("an opcode");
        let result = match opcode {
            super::op::STORE
            | super::op::LOOP_MERGE
            | super::op::SELECTION_MERGE
            | super::op::BRANCH..=super::op::SWITCH
            | RETURN_VALUE
            | LINE
            | super::op::FUNCTION_END => None,
            super::op::LABEL | TYPE_VOID..=super::op::TYPE_POINTER => instruction.word(1),
            _ => instruction.word(2),
        };
        if let Some(id) = result {
            assert!(id < bound, "the identifier {id} exceeds the bound {bound}");
            assert!(
                defined.insert(id),
                "the identifier {id} has two definitions"
            );
        }
        assert!(
            !after_merge || (super::op::BRANCH..=super::op::SWITCH).contains(&opcode),
            "the opcode {opcode} after a merge instruction"
        );
        after_merge = matches!(opcode, LOOP_MERGE | SELECTION_MERGE);
        match opcode {
            super::op::FUNCTION => (in_block, after_variables) = (false, false),
            super::op::LABEL => in_block = true,
            super::op::VARIABLE => assert!(!after_variables, "a variable after other code"),
            _ => after_variables = in_block,
        }
    }
}

/// Asserts that the rewrite of `words` has no phi and returns `expected`
/// for the input 4, as `words` itself does.
fn assert_rewritten(words: &[u32], expected: u32) -> Vec<u32> {
    assert_eq!(run(words, 4), expected, "the module of the test");
    let rewritten = without_phis(Cow::Borrowed(words)).into_owned();
    assert_eq!(count(&rewritten, super::op::PHI), 0);
    assert_well_formed(&rewritten);
    assert_eq!(run(&rewritten, 4), expected, "the rewritten module");
    rewritten
}

/// Asserts that `words` comes back as it is.
fn assert_unchanged(words: &[u32]) {
    assert!(matches!(
        without_phis(Cow::Borrowed(words)),
        Cow::Borrowed(same) if same == words
    ));
}

/// Asserts that `words` comes back as it is or well formed.
fn assert_well_formed_if_rewritten(words: &[u32]) {
    if let Cow::Owned(rewritten) = without_phis(Cow::Borrowed(words)) {
        assert_well_formed(&rewritten);
    }
}

const PHI: u32 = super::op::PHI;
const LABEL: u32 = super::op::LABEL;
const BRANCH: u32 = super::op::BRANCH;
const LOOP_MERGE: u32 = super::op::LOOP_MERGE;
const SELECTION_MERGE: u32 = super::op::SELECTION_MERGE;

/// The sum of a counter from 0 to the input, exclusive.
const SUM: &[(u32, &[u32])] = &[
    (LABEL, &[100]),
    (BRANCH, &[101]),
    (LABEL, &[101]),
    (PHI, &[UINT, 201, ZERO, 100, 204, 103]),
    (PHI, &[UINT, 202, ZERO, 100, 205, 103]),
    (LESS, &[BOOL, 203, 201, INPUT]),
    (LOOP_MERGE, &[104, 103, 0]),
    (BRANCH_CONDITIONAL, &[203, 102, 104]),
    (LABEL, &[102]),
    (ADD, &[UINT, 205, 202, 201]),
    (BRANCH, &[103]),
    (LABEL, &[103]),
    (ADD, &[UINT, 204, 201, ZERO + 1]),
    (BRANCH, &[101]),
    (LABEL, &[104]),
    (RETURN_VALUE, &[202]),
];

#[test]
fn a_sum_with_a_counter_keeps_its_value() {
    let rewritten = assert_rewritten(&module(SUM), 6);
    assert_eq!(count(&rewritten, super::op::VARIABLE), 4);
    assert_eq!(count(&rewritten, super::op::TYPE_POINTER), 1);
}

#[test]
fn a_pointer_type_of_the_module_is_used_again() {
    let words = module_with(&[(super::op::TYPE_POINTER, &[7, 7, UINT])], SUM);
    let rewritten = assert_rewritten(&words, 6);
    assert_eq!(count(&rewritten, super::op::TYPE_POINTER), 1);
}

/// A loop of one block, which is its own predecessor, with two values that
/// swap, a value that is undefined in the first round, and source lines
/// between the phis.
const SWAP: &[(u32, &[u32])] = &[
    (LABEL, &[100]),
    (super::op::UNDEF, &[UINT, 200]),
    (BRANCH, &[101]),
    (LABEL, &[101]),
    (LINE, &[9, 1, 1]),
    (PHI, &[UINT, 201, ZERO + 1, 100, 202, 101]),
    (LINE, &[9, 2, 1]),
    (PHI, &[UINT, 202, INPUT, 100, 201, 101]),
    (PHI, &[UINT, 203, ZERO, 100, 205, 101]),
    (PHI, &[UINT, 204, 200, 100, 203, 101]),
    (ADD, &[UINT, 205, 203, ZERO + 1]),
    (LESS, &[BOOL, 206, 205, ZERO + 4]),
    (LOOP_MERGE, &[102, 101, 0]),
    (BRANCH_CONDITIONAL, &[206, 101, 102]),
    (LABEL, &[102]),
    (MULTIPLY, &[UINT, 207, 201, ZERO + 9]),
    (ADD, &[UINT, 208, 207, 202]),
    (MULTIPLY, &[UINT, 209, 208, ZERO + 9]),
    (ADD, &[UINT, 210, 209, 204]),
    (RETURN_VALUE, &[210]),
];

#[test]
fn values_that_swap_in_a_block_that_is_its_own_predecessor_stay_right() {
    let rewritten = assert_rewritten(&module(SWAP), (4 * 9 + 1) * 9 + 2);
    assert_eq!(count(&rewritten, LINE), 2);
}

#[test]
fn an_undefined_constant_of_the_module_is_a_value_of_a_phi() {
    let code: Vec<(u32, &[u32])> = SWAP
        .iter()
        .copied()
        .filter(|(opcode, _)| *opcode != super::op::UNDEF)
        .collect();
    let words = module_with(&[(super::op::UNDEF, &[UINT, 200])], &code);
    assert_rewritten(&words, (4 * 9 + 1) * 9 + 2);
}

#[test]
fn nested_loops_keep_their_values() {
    let words = module(&[
        (LABEL, &[100]),
        (BRANCH, &[101]),
        (LABEL, &[101]),
        (PHI, &[UINT, 201, ZERO, 100, 211, 107]),
        (PHI, &[UINT, 202, ZERO, 100, 204, 107]),
        (LESS, &[BOOL, 203, 201, INPUT]),
        (LOOP_MERGE, &[108, 107, 0]),
        (BRANCH_CONDITIONAL, &[203, 102, 108]),
        (LABEL, &[102]),
        (BRANCH, &[103]),
        (LABEL, &[103]),
        (PHI, &[UINT, 204, 202, 102, 207, 105]),
        (PHI, &[UINT, 205, ZERO, 102, 208, 105]),
        (LESS, &[BOOL, 206, 205, 201]),
        (LOOP_MERGE, &[106, 105, 0]),
        (BRANCH_CONDITIONAL, &[206, 104, 106]),
        (LABEL, &[104]),
        (MULTIPLY, &[UINT, 209, 201, 205]),
        (ADD, &[UINT, 207, 204, 209]),
        (BRANCH, &[105]),
        (LABEL, &[105]),
        (ADD, &[UINT, 208, 205, ZERO + 1]),
        (BRANCH, &[103]),
        (LABEL, &[106]),
        (BRANCH, &[107]),
        (LABEL, &[107]),
        (ADD, &[UINT, 211, 201, ZERO + 1]),
        (BRANCH, &[101]),
        (LABEL, &[108]),
        (RETURN_VALUE, &[202]),
    ]);
    let expected = (0..4).map(|i| (0..i).map(|j| i * j).sum::<u32>()).sum();
    assert_rewritten(&words, expected);
}

#[test]
fn a_phi_after_a_switch_takes_the_value_of_the_case() {
    let code: &[(u32, &[u32])] = &[
        (LABEL, &[100]),
        (SELECTION_MERGE, &[104, 0]),
        (super::op::SWITCH, &[INPUT, 103, 4, 101, 5, 102]),
        (LABEL, &[101]),
        (ADD, &[UINT, 201, INPUT, ZERO + 3]),
        (BRANCH, &[104]),
        (LABEL, &[102]),
        (BRANCH, &[104]),
        (LABEL, &[103]),
        (BRANCH, &[104]),
        (LABEL, &[104]),
        (PHI, &[UINT, 202, 201, 101, ZERO + 8, 102, INPUT, 103]),
        (RETURN_VALUE, &[202]),
    ];
    let words = module(code);
    let rewritten = assert_rewritten(&words, 7);
    for input in [5, 6] {
        assert_eq!(run(&rewritten, input), run(&words, input));
    }
}

/// Returns a module with a phi of the type `OTHER`, which `types` declare,
/// after `SUM`.
fn with_other_phi(types: &[(u32, &[u32])]) -> Vec<u32> {
    let code: Vec<(u32, &[u32])> = [(LABEL, &[90][..]), (BRANCH, &[91]), (LABEL, &[91])]
        .into_iter()
        .chain([(PHI, &[OTHER, 300, 301, 90][..]), (BRANCH, &[100])])
        .chain(SUM.iter().copied())
        .collect();
    module_with(types, &code)
}

#[test]
fn a_phi_of_a_type_that_no_variable_holds_stays() {
    let wrapped = [80_u32, 81, 82];
    let kinds: [(u32, &[u32]); 6] = [
        (super::op::TYPE_POINTER, &[80, 12, UINT]),
        (TYPE_IMAGE, &[80, UINT, 1, 0, 0, 0, 1, 0]),
        (TYPE_SAMPLER, &[80]),
        (TYPE_SAMPLED_IMAGE, &[80, 79]),
        (TYPE_ACCELERATION_STRUCTURE, &[80]),
        (TYPE_RAY_QUERY, &[80]),
    ];
    for (opcode, operands) in kinds {
        let mut own = operands.to_vec();
        own[0] = OTHER;
        let source: (u32, &[u32]) = (super::op::VARIABLE, &[OTHER, 301, UNIFORM_CONSTANT]);
        let plain = with_other_phi(&[(opcode, &own), source]);
        let in_a_struct = with_other_phi(&[
            (opcode, operands),
            (super::op::TYPE_STRUCT, &[OTHER, UINT, wrapped[0]]),
            source,
        ]);
        let in_an_array_of_structs = with_other_phi(&[
            (opcode, operands),
            (super::op::TYPE_STRUCT, &[wrapped[1], wrapped[0]]),
            (super::op::TYPE_ARRAY, &[OTHER, wrapped[1], ZERO + 2]),
            source,
        ]);
        for words in [plain, in_a_struct, in_an_array_of_structs] {
            let rewritten = without_phis(Cow::Borrowed(&words)).into_owned();
            let phis: Vec<&[u32]> = read(&rewritten)
                .iter()
                .filter(|instruction| instruction.is(PHI))
                .map(|phi| phi.0)
                .collect();
            assert_eq!(phis, [[5 << 16 | PHI, OTHER, 300, 301, 90]], "{opcode}");
            assert_well_formed(&rewritten);
        }
    }
}

#[test]
fn a_module_whose_only_phi_stays_comes_back_as_it_is() {
    assert_unchanged(&module_with(
        &[
            (TYPE_SAMPLER, &[OTHER]),
            (super::op::VARIABLE, &[OTHER, 301, UNIFORM_CONSTANT]),
        ],
        &[
            (LABEL, &[90]),
            (BRANCH, &[91]),
            (LABEL, &[91]),
            (PHI, &[OTHER, 300, 301, 90]),
            (RETURN_VALUE, &[INPUT]),
        ],
    ));
}

#[test]
fn a_struct_and_an_array_of_plain_values_get_variables() {
    let types: [(u32, &[u32]); 2] = [
        (super::op::TYPE_ARRAY, &[80, UINT, ZERO + 2]),
        (super::op::TYPE_STRUCT, &[OTHER, 80, BOOL]),
    ];
    let [array, structure] = types;
    let words = with_other_phi(&[array, structure, (super::op::UNDEF, &[OTHER, 301])]);
    let rewritten = without_phis(Cow::Borrowed(&words)).into_owned();
    assert_eq!(count(&rewritten, PHI), 0);
    assert_eq!(count(&rewritten, super::op::TYPE_POINTER), 2);
    assert_well_formed(&rewritten);
}

#[test]
fn a_module_without_phis_comes_back_as_it_is() {
    assert_unchanged(&module(&[
        (LABEL, &[100]),
        (ADD, &[UINT, 200, INPUT, ZERO + 1]),
        (RETURN_VALUE, &[200]),
    ]));
}

#[test]
fn a_module_that_ends_too_early_comes_back_as_it_is() {
    let words = module(SWAP);
    let mut ends = HashSet::new();
    let mut end = super::HEADER_WORDS;
    for instruction in read(&words) {
        ends.insert(end);
        end += instruction.0.len();
    }
    for length in 0..words.len() {
        let start = &words[..length];
        if ends.contains(&length) {
            assert_well_formed_if_rewritten(start);
        } else {
            assert_unchanged(start);
        }
    }
}

#[test]
fn a_module_with_a_broken_phi_comes_back_as_it_is() {
    let broken: [&[u32]; 5] = [
        &[UINT],
        &[UINT, 300, ZERO],
        &[UINT, 300, 400, 90],
        &[UINT, 300, ZERO, 400],
        &[UINT, 300, ZERO, 104],
    ];
    for operands in broken {
        let code: Vec<(u32, &[u32])> = [(LABEL, &[90][..]), (BRANCH, &[91]), (LABEL, &[91])]
            .into_iter()
            .chain([(PHI, operands), (BRANCH, &[100])])
            .chain(SUM.iter().copied())
            .collect();
        assert_unchanged(&module(&code));
    }
    let mut full = module(SUM);
    full[super::BOUND] = u32::MAX;
    assert_unchanged(&full);
}

/// A sequence of numbers that is the same in every run.
struct Numbers(u32);

impl Numbers {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        usize::try_from(self.0 >> 16).expect("a small number") % bound
    }

    fn pick(&mut self, values: &[u32]) -> u32 {
        values[self.below(values.len())]
    }
}

/// Returns a loop of four rounds that carries four values. Each round
/// computes sums and products of them, chooses between two of the results
/// through a selection, and carries any of the values into any phi.
fn random_loop(numbers: &mut Numbers) -> Vec<u32> {
    let carried = [201, 202, 203, 204];
    let mut known = vec![INPUT, ZERO, ZERO + 1, ZERO + 7];
    known.extend(carried);
    let mut computation = Vec::new();
    for id in 210..216 {
        let opcode = [ADD, MULTIPLY][numbers.below(2)];
        computation.push((
            opcode,
            [UINT, id, numbers.pick(&known), numbers.pick(&known)],
        ));
        known.push(id);
    }
    let chosen = [
        UINT,
        220,
        numbers.pick(&known),
        102,
        numbers.pick(&known),
        103,
    ];
    known.push(220);
    let phis = carried.map(|id| {
        let first = numbers.pick(&[INPUT, ZERO, ZERO + 1, ZERO + 7]);
        [UINT, id, first, 100, numbers.pick(&known), 104]
    });
    let condition = [
        BOOL,
        230,
        numbers.pick(&known[..14]),
        numbers.pick(&known[..14]),
    ];

    let mut code: Vec<(u32, &[u32])> = vec![(LABEL, &[100]), (BRANCH, &[101]), (LABEL, &[101])];
    code.push((PHI, &[UINT, 205, ZERO, 100, 206, 104]));
    code.extend(phis.iter().map(|phi| (PHI, &phi[..])));
    code.push((LESS, &[BOOL, 207, 205, ZERO + 4]));
    code.push((LOOP_MERGE, &[106, 104, 0]));
    code.push((BRANCH_CONDITIONAL, &[207, 105, 106]));
    code.push((LABEL, &[105]));
    code.extend(
        computation
            .iter()
            .map(|(opcode, operands)| (*opcode, &operands[..])),
    );
    code.push((LESS, &condition));
    code.push((SELECTION_MERGE, &[104, 0]));
    code.push((BRANCH_CONDITIONAL, &[230, 102, 103]));
    code.extend([
        (LABEL, &[102][..]),
        (BRANCH, &[104]),
        (LABEL, &[103]),
        (BRANCH, &[104]),
        (LABEL, &[104]),
    ]);
    code.push((PHI, &chosen));
    code.push((ADD, &[UINT, 206, 205, ZERO + 1]));
    code.push((BRANCH, &[101]));
    code.push((LABEL, &[106]));
    let mix: [[u32; 4]; 4] = [
        [UINT, 240, 201, 202],
        [UINT, 241, 240, 203],
        [UINT, 242, 241, ZERO + 7],
        [UINT, 243, 242, 204],
    ];
    for (opcode, operands) in [ADD, MULTIPLY, ADD, ADD].into_iter().zip(&mix) {
        code.push((opcode, operands));
    }
    code.push((RETURN_VALUE, &[243]));
    module(&code)
}

#[test]
fn random_loops_keep_their_values() {
    let mut numbers = Numbers(1);
    for _ in 0..300 {
        let words = random_loop(&mut numbers);
        assert_rewritten(&words, run(&words, 4));
    }
}

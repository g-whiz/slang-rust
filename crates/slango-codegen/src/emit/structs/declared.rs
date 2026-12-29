use std::collections::HashSet;

use proc_macro2::{Ident, TokenStream};
use slango::__private::{
    ElementType, FieldType, ParameterKind, Pointee, Structure, UniformStructure,
};

use super::{Definition, MemberKind, MixedBuffer, Structures, Use, child};
use crate::emit::handles::structure_holds_handle;
use crate::emit::types::Inputs;
use crate::names::Scope;

/// The structures that the parameters of a module declare, also those of the
/// parameters that no generated item takes.
///
/// No generated item needs these structs, so a structure that the generator
/// does not support gets none and causes no error.
#[derive(Debug)]
pub(in crate::emit) struct Declared<'a> {
    /// The structures, each after those that it holds.
    structures: Structures<'a>,
    /// The names of the structures that get no struct, because one of that name
    /// holds a descriptor handle or is unsupported, or because two different
    /// ones have it.
    refused: HashSet<&'a str>,
}

impl<'a> Declared<'a> {
    pub(in crate::emit) fn collect(all: &[Inputs<'a>], pointees: &'a [Pointee]) -> Self {
        let mut declared = Self {
            structures: Structures::new(pointees),
            refused: HashSet::new(),
        };
        for inputs in all {
            for parameter in &inputs.parameters {
                if let ParameterKind::Buffer {
                    element, packed, ..
                } = &parameter.kind
                {
                    let at = Use {
                        owner: inputs.owner,
                        parameter: &parameter.path,
                    };
                    declared.buffer(element, packed.as_ref(), at);
                }
            }
            let mut innermost_first = inputs.structures.clone();
            innermost_first.sort_by_key(|structure| std::cmp::Reverse(structure.path.len()));
            for structure in innermost_first {
                declared.uniform(inputs, structure);
            }
        }
        declared
    }

    fn buffer(&mut self, element: &'a ElementType, packed: Option<&'a Structure>, at: Use<'a>) {
        let ElementType::Structure(structure) = element else {
            return;
        };
        if let Some(packed) = packed {
            self.held(structure, packed, at);
        }
        if structure_holds_handle(structure) || self.structures.buffer(element, packed, at).is_err()
        {
            self.refused.insert(&structure.name);
        }
    }

    /// Records every structure that `structure` holds on its own, so that one
    /// inside a structure without a struct still gets its struct.
    fn held(&mut self, structure: &'a Structure, packed: &'a Structure, at: Use<'a>) {
        for (field, packed_field) in structure.fields.iter().zip(&packed.fields) {
            if let (FieldType::Structure(inner), FieldType::Structure(packed_inner)) =
                (&field.ty, &packed_field.ty)
            {
                self.held(inner, packed_inner, at);
                if structure_holds_handle(inner)
                    || self.structures.element(inner, packed_inner, at).is_err()
                {
                    self.refused.insert(&inner.name);
                }
            }
        }
    }

    fn uniform(&mut self, inputs: &Inputs<'a>, structure: &'a UniformStructure) {
        let holds_handle = inputs.parameters.iter().any(|parameter| {
            matches!(parameter.kind, ParameterKind::Handle(_))
                && child(&parameter.path, &structure.path).is_some()
        });
        if holds_handle
            || self
                .structures
                .uniform(inputs, structure, MixedBuffer::LeftOut)
                .is_err()
        {
            self.refused.insert(&structure.name);
        }
    }

    /// Returns each structure that gets a struct, with its items.
    ///
    /// A structure of `named` has the name given there. Any other one takes its
    /// name in `types`, and only when it gets a struct, so that it keeps no
    /// name from another structure without using it.
    pub(super) fn structs(
        &self,
        named: &[(&Definition<'a>, Ident)],
        types: &mut Scope,
    ) -> Vec<(&Definition<'a>, TokenStream)> {
        let mut structs: Vec<(&Definition<'a>, TokenStream)> = Vec::new();
        for definition in &self.structures.definitions {
            let holds_only_structs = definition.members.iter().all(|member| match member.kind {
                MemberKind::Structure(name) => structs.iter().any(|(inner, _)| inner.name == name),
                MemberKind::Value(_) | MemberKind::Handle => true,
            });
            if self.refused.contains(definition.name) || !holds_only_structs {
                continue;
            }
            let mut types_with_name = types.clone();
            let name = match named
                .iter()
                .find(|(other, _)| other.name == definition.name)
            {
                Some((other, name)) => other.agrees_with(definition).then(|| name.clone()),
                None => definition.take_name(&mut types_with_name).ok(),
            };
            let items = name.and_then(|name| {
                let contents = self.structures.contents(definition);
                definition.items(&name, contents).ok()
            });
            if let Some(items) = items {
                *types = types_with_name;
                structs.push((definition, items));
            }
        }
        structs
    }
}

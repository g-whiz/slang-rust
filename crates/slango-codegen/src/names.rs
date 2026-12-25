use proc_macro2::{Ident, Span};

use crate::error::{Error, ErrorKind, Result};

pub(crate) const NAME: &str = "name an item of the bindings";

const KEYWORDS: [&str; 52] = [
    "Self", "abstract", "as", "async", "await", "become", "box", "break", "const", "continue",
    "crate", "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if",
    "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub",
    "ref", "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

const NOT_RAW: [&str; 4] = ["Self", "crate", "self", "super"];

/// Returns the words of a Slang name or parameter path in lowercase, without
/// the separators `_` and `.`.
///
/// A word also ends before an uppercase letter that follows a lowercase
/// letter or a digit, and before the last uppercase letter of a run that a
/// lowercase letter follows, so an acronym is one word: `HTTPServer` gives
/// `http` and `server`.
fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut previous: Option<char> = None;
    let mut characters = name.chars().peekable();
    while let Some(character) = characters.next() {
        if matches!(character, '_' | '.') {
            words.push(std::mem::take(&mut word));
            previous = None;
            continue;
        }
        let starts_word = character.is_ascii_uppercase()
            && previous.is_some_and(|previous| {
                previous.is_ascii_lowercase()
                    || previous.is_ascii_digit()
                    || (previous.is_ascii_uppercase()
                        && characters.peek().is_some_and(char::is_ascii_lowercase))
            });
        if starts_word {
            words.push(std::mem::take(&mut word));
        }
        word.push(character.to_ascii_lowercase());
        previous = Some(character);
    }
    words.push(word);
    words.retain(|word| !word.is_empty());
    words
}

/// Returns the Rust name of a field for a Slang name or parameter path: its
/// words in snake case.
///
/// The underscores at both ends of the name stay, so that a name such as
/// `self_` or `_1st` keeps what makes it a Rust identifier.
pub(crate) fn snake_case(path: &str) -> String {
    let words = words(path);
    if words.is_empty() {
        return path.to_owned();
    }
    let leading = path.len() - path.trim_start_matches('_').len();
    let trailing = path.len() - path.trim_end_matches('_').len();
    format!(
        "{}{}{}",
        "_".repeat(leading),
        words.join("_"),
        "_".repeat(trailing)
    )
}

/// Returns the Rust name of a type for a Slang name: its words in upper camel
/// case.
///
/// A leading underscore stays only before a digit, with which no Rust
/// identifier starts.
pub(crate) fn upper_camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for word in words(name) {
        let mut characters = word.chars();
        if let Some(first) = characters.next() {
            if out.is_empty() && first.is_ascii_digit() && name.starts_with('_') {
                out.push('_');
            }
            out.push(first.to_ascii_uppercase());
            out.extend(characters);
        }
    }
    out
}

/// Returns the identifier for a Rust name, raw when the name is a keyword.
///
/// `what` names the Slang item that the name comes from, such as
/// ``the kernel `main` ``, for the error.
pub(crate) fn ident(name: &str, what: &str) -> Result<Ident> {
    let mut characters = name.chars();
    let valid = characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
        && name != "_";
    if !valid || NOT_RAW.contains(&name) {
        return Err(
            Error::new(ErrorKind::NameConflict, NAME).with_detail(format!(
                "{what} becomes the Rust name `{name}`, which is not a Rust identifier"
            )),
        );
    }
    if KEYWORDS.contains(&name) {
        Ok(Ident::new_raw(name, Span::call_site()))
    } else {
        Ok(Ident::new(name, Span::call_site()))
    }
}

/// The Rust names already taken in one scope of the generated code, each
/// with the Slang item that took it, so that a second item with the same
/// name is reported with both.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scope {
    taken: Vec<(String, String)>,
}

impl Scope {
    /// Returns a scope in which each of `reserved` is taken by `owner`.
    pub(crate) fn reserving(reserved: &[&str], owner: &str) -> Self {
        let mut scope = Self::default();
        scope.reserve(reserved, owner);
        scope
    }

    /// Takes each of `reserved` for `owner`.
    pub(crate) fn reserve(&mut self, reserved: &[&str], owner: &str) {
        self.taken.extend(
            reserved
                .iter()
                .map(|name| ((*name).to_owned(), owner.to_owned())),
        );
    }

    /// Takes `name` for `what`, the Slang item it comes from, and returns
    /// its identifier, or an error that names both items when another item
    /// took it first.
    pub(crate) fn take(&mut self, name: String, what: String) -> Result<Ident> {
        if let Some((_, owner)) = self.taken.iter().find(|(taken, _)| *taken == name) {
            return Err(
                Error::new(ErrorKind::NameConflict, NAME).with_detail(format!(
                    "{owner} and {what} both become the Rust name `{name}`"
                )),
            );
        }
        let ident = ident(&name, &what)?;
        self.taken.push((name, what));
        Ok(ident)
    }
}

#[cfg(test)]
mod tests {
    use super::{Scope, ident, snake_case, upper_camel_case};
    use crate::ErrorKind;

    /// Slang names with the Rust names of their field and of their type.
    const NAMES: [(&str, &str, &str); 27] = [
        ("count", "count", "Count"),
        ("computeMain", "compute_main", "ComputeMain"),
        ("compute_main", "compute_main", "ComputeMain"),
        ("Settings", "settings", "Settings"),
        ("CSMain", "cs_main", "CsMain"),
        ("MY_KERNEL", "my_kernel", "MyKernel"),
        ("HTTPServer", "http_server", "HttpServer"),
        ("gHDRScale", "g_hdr_scale", "GHdrScale"),
        ("loadHDR", "load_hdr", "LoadHdr"),
        ("XYZ", "xyz", "Xyz"),
        ("X", "x", "X"),
        ("aB", "a_b", "AB"),
        ("ABc", "a_bc", "ABc"),
        ("vector3Length", "vector3_length", "Vector3Length"),
        ("float3x3", "float3x3", "Float3x3"),
        ("BVH8Node", "bvh8_node", "Bvh8Node"),
        ("Texture2D", "texture2_d", "Texture2D"),
        ("mip_0_size", "mip_0_size", "Mip0Size"),
        ("two__parts", "two_parts", "TwoParts"),
        ("__scale__twice", "__scale_twice", "ScaleTwice"),
        ("_Tail", "_tail", "Tail"),
        ("type_", "type_", "Type"),
        ("self_", "self_", "Self"),
        ("_3DGrid", "_3_d_grid", "_3DGrid"),
        ("params.offset", "params_offset", "ParamsOffset"),
        ("cb.innerValue", "cb_inner_value", "CbInnerValue"),
        ("a._b", "a_b", "AB"),
    ];

    #[test]
    fn a_slang_name_gives_a_field_in_snake_case_and_a_type_in_upper_camel_case() {
        for (name, field, ty) in NAMES {
            assert_eq!(snake_case(name), field, "{name}");
            assert_eq!(upper_camel_case(name), ty, "{name}");
        }
    }

    #[test]
    fn a_name_without_a_word_or_with_a_leading_digit_gives_no_identifier() {
        for (name, field, ty) in [("_", "_", ""), ("", "", ""), ("1st", "1st", "1st")] {
            assert_eq!(snake_case(name), field, "{name}");
            assert_eq!(upper_camel_case(name), ty, "{name}");
            assert!(ident(field, "the parameter").is_err(), "{name}");
            assert!(ident(ty, "the kernel").is_err(), "{name}");
        }
    }

    #[test]
    fn ident_makes_a_keyword_a_raw_identifier() -> crate::Result<()> {
        assert_eq!(ident("type", "the parameter `type`")?.to_string(), "r#type");
        assert_eq!(ident("gen", "the parameter `gen`")?.to_string(), "r#gen");
        assert_eq!(
            ident("scale", "the parameter `scale`")?.to_string(),
            "scale"
        );
        Ok(())
    }

    #[test]
    fn ident_rejects_a_name_that_is_no_identifier_even_when_raw() {
        for name in [
            "self",
            "Self",
            "super",
            "crate",
            "_",
            "",
            "1st",
            "ma\u{df}e",
        ] {
            let error = ident(name, "the kernel `k`").err();
            assert_eq!(
                error.as_ref().map(crate::Error::kind),
                Some(ErrorKind::NameConflict),
                "{name}"
            );
            assert_eq!(
                error.map(|error| error.to_string()),
                Some(format!(
                    "cannot name an item of the bindings: the kernel `k` becomes the Rust name `{name}`, which is not a Rust identifier"
                ))
            );
        }
    }

    #[test]
    fn scope_reports_a_second_item_with_the_same_name_with_both_items() -> crate::Result<()> {
        let mut scope = Scope::reserving(&["load", "module"], "a method of `Shader`");
        scope.take("saxpy".to_owned(), "the kernel `saxpy`".to_owned())?;
        let error = scope
            .take("saxpy".to_owned(), "the kernel `Saxpy`".to_owned())
            .err();
        assert_eq!(
            error.map(|error| (error.kind(), error.to_string())),
            Some((
                ErrorKind::NameConflict,
                "cannot name an item of the bindings: the kernel `saxpy` and the kernel `Saxpy` both become the Rust name `saxpy`".to_owned()
            ))
        );
        let reserved = scope
            .take("module".to_owned(), "the kernel `module`".to_owned())
            .err()
            .map(|error| error.to_string());
        assert_eq!(
            reserved.as_deref(),
            Some(
                "cannot name an item of the bindings: a method of `Shader` and the kernel `module` both become the Rust name `module`"
            )
        );
        Ok(())
    }
}

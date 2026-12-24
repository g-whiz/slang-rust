use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// The directory of the module `slang.neural` in the Slang source tree.
const NEURAL_DIR: &str = "source/standard-modules/neural";

/// The variable that Cargo sets in a build with the feature `neural`.
const FEATURE: &str = "CARGO_FEATURE_NEURAL";

/// The variable of the directory of the Slang source tree, which `slang-src`
/// exports.
const SOURCE_ROOT: &str = "DEP_SLANG_SRC_ROOT";

const OUT_DIR: &str = "OUT_DIR";

/// What the logic of the build script reads and writes.
trait Host {
    /// Returns the value of an environment variable, or `None` when it is
    /// not set.
    fn var(&self, name: &str) -> Option<OsString>;

    /// Returns the text of the file at `path`.
    fn read(&self, path: &Path) -> io::Result<String>;

    /// Writes `text` as the whole file at `path`.
    fn write(&self, path: &Path, text: &str) -> io::Result<()>;
}

/// The failure of the build script.
#[derive(PartialEq, Eq)]
struct BuildError(String);

impl fmt::Debug for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The module `slang.neural` as one text, and the files that it was read
/// from.
#[derive(Debug, PartialEq, Eq)]
struct Joined {
    text: String,
    files: Vec<PathBuf>,
}

/// Returns the name that `line` includes, for a line of the form
/// `__include "name";` or `__include name;`, or `None` for any other line.
fn included_name(line: &str) -> Option<&str> {
    let argument = line
        .strip_prefix("__include")?
        .trim()
        .strip_suffix(';')?
        .trim_end();
    let name = match argument.strip_prefix('"') {
        Some(quoted) => quoted.strip_suffix('"')?,
        None => argument,
    };
    let is_name = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    is_name.then_some(name)
}

/// Returns the name that the line `line` of the file at `path` includes, or
/// `None` when the line includes nothing.
fn include_of<'l>(path: &Path, line: &'l str) -> Result<Option<&'l str>, BuildError> {
    if !line.starts_with("__include") {
        return Ok(None);
    }
    match included_name(line) {
        Some(name) => Ok(Some(name)),
        None => Err(BuildError(format!(
            "the line `{line}` of {} is not of the form `__include \"name\";` or `__include name;`, so the build script of slango cannot join the module slang.neural",
            path.display()
        ))),
    }
}

/// Returns the lines of `text`, the text of the file at `path`, without each
/// block from a line `#ifdef UNIT_TEST` to the next line `#endif`, which
/// includes the unit tests of the module, or fails for a block without an
/// end, which would drop the rest of the module.
fn without_unit_tests<'t>(path: &Path, text: &'t str) -> Result<Vec<&'t str>, BuildError> {
    let mut lines = Vec::new();
    let mut in_unit_tests = false;
    for line in text.lines() {
        if in_unit_tests {
            in_unit_tests = line.trim_end() != "#endif";
        } else if line.trim_end() == "#ifdef UNIT_TEST" {
            in_unit_tests = true;
        } else {
            lines.push(line);
        }
    }
    if in_unit_tests {
        return Err(BuildError(format!(
            "the block `#ifdef UNIT_TEST` of {} has no line `#endif`, so the build script of slango cannot join the module slang.neural",
            path.display()
        )));
    }
    Ok(lines)
}

/// Joins the module `slang.neural` of the Slang source tree at `root` into
/// one text, in which the text of each file that `neural.slang` includes
/// stands in the place of its `__include` line, because a module that a
/// program loads from memory has no directory of files to include.
fn join(host: &impl Host, root: &Path) -> Result<Joined, BuildError> {
    let directory = root.join(NEURAL_DIR);
    let read = |path: &Path| {
        host.read(path).map_err(|error| {
            BuildError(format!(
                "cannot read {}, a file of the module slang.neural that the feature `neural` of slango embeds: {error}",
                path.display()
            ))
        })
    };
    let main = directory.join("neural.slang");
    let main_text = read(&main)?;
    let lines = without_unit_tests(&main, &main_text)?;
    let mut names = Vec::new();
    for line in &lines {
        names.extend(include_of(&main, line)?);
    }
    let mut text = String::new();
    let mut files = vec![main.clone()];
    for line in lines {
        let Some(name) = include_of(&main, line)? else {
            text.push_str(line);
            text.push('\n');
            continue;
        };
        let path = directory.join(format!("{name}.slang"));
        for line in read(&path)?.lines() {
            if let Some(nested) = include_of(&path, line)? {
                if !names.contains(&nested) {
                    return Err(BuildError(format!(
                        "{} includes `{nested}`, which {} does not include, so the build script of slango cannot join the module slang.neural",
                        path.display(),
                        main.display()
                    )));
                }
                continue;
            }
            if !line.starts_with("implementing") {
                text.push_str(line);
                text.push('\n');
            }
        }
        files.push(path);
    }
    Ok(Joined { text, files })
}

/// Returns the path in the environment variable `name`, which Cargo sets.
fn directory(host: &impl Host, name: &str) -> Result<PathBuf, BuildError> {
    host.var(name).map(PathBuf::from).ok_or_else(|| {
        BuildError(format!(
            "{name} is not set, so the build script of slango cannot embed the module slang.neural"
        ))
    })
}

/// Writes the joined module `slang.neural` into the output directory in a
/// build with the feature `neural`, and returns the instructions for Cargo.
fn embed(host: &impl Host) -> Result<Vec<String>, BuildError> {
    let mut instructions = vec![
        "cargo::rerun-if-changed=build.rs".to_owned(),
        "cargo::rerun-if-changed=neural_source.rs".to_owned(),
    ];
    if host.var(FEATURE).is_none() {
        return Ok(instructions);
    }
    let joined = join(host, &directory(host, SOURCE_ROOT)?)?;
    let output = directory(host, OUT_DIR)?.join("neural.slang");
    host.write(&output, &joined.text)
        .map_err(|error| BuildError(format!("cannot write {}: {error}", output.display())))?;
    instructions.extend(
        joined
            .files
            .iter()
            .map(|file| format!("cargo::rerun-if-changed={}", file.display())),
    );
    Ok(instructions)
}

//! The tests of the lookup of plain functions, with the cases that the tests
//! of the other device types run on their devices.

use std::fs;
use std::path::PathBuf;

use slango::{AdapterSelection, Device, ErrorKind};

use crate::common::{device_on, load, shader};

/// Checks that the functions of `functions.slang` that a call can serve are
/// found on `device`, and that every other name is refused with its kind.
#[expect(
    clippy::expect_used,
    clippy::panic,
    reason = "the helper fails the test when the module does not load or a lookup has the wrong result"
)]
pub(super) fn assert_functions_are_found_or_refused(device: &Device) {
    let module = device
        .load_module(shader("functions.slang"))
        .expect("the module loads");
    for name in [
        "energy",
        "lerp",
        "shared",
        "noise::value",
        "Shape::unit",
        "Shape::corner",
        "included",
        "PartShape::unit",
    ] {
        match module.function(name) {
            Ok(function) => assert_eq!(function.name(), name),
            Err(error) => panic!("`{name}` is refused: {error}"),
        }
    }
    for (name, kind, text) in [
        ("missing", ErrorKind::InvalidArgument, "itself declares no"),
        (
            "imported_only",
            ErrorKind::InvalidArgument,
            "itself declares no",
        ),
        ("step", ErrorKind::InvalidArgument, "itself declares no"),
        ("noise.value", ErrorKind::InvalidArgument, "joined by `::`"),
        ("twice", ErrorKind::InvalidArgument, "2 times"),
        ("same", ErrorKind::InvalidArgument, "generic"),
        ("run", ErrorKind::InvalidArgument, "entry point"),
        ("Shape::area", ErrorKind::InvalidArgument, "`static`"),
        ("Shape::perimeter", ErrorKind::InvalidArgument, "`static`"),
        ("PartShape::area", ErrorKind::InvalidArgument, "`static`"),
        ("side_of", ErrorKind::UnsupportedParameter, "`Shape`"),
        ("positive", ErrorKind::UnsupportedParameter, "`bool`"),
        (
            "amplify",
            ErrorKind::UnsupportedParameter,
            "global parameter",
        ),
    ] {
        let error = module
            .function(name)
            .err()
            .unwrap_or_else(|| panic!("`{name}` is found"));
        assert_eq!(error.kind(), kind, "{name}: {error}");
        assert!(error.to_string().contains(text), "{name}: {error}");
    }
}

#[test]
fn functions_are_found_or_refused() {
    assert_functions_are_found_or_refused(&device_on(AdapterSelection::Default));
}

#[test]
fn a_module_without_entry_points_has_functions_that_outlive_it() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, "float half_of(float x) { return x * 0.5; }");
    let function = module.function("half_of")?;
    drop(module);
    assert_eq!(function.clone().name(), "half_of");
    Ok(())
}

#[test]
fn a_module_whose_name_no_import_can_write_has_no_functions() {
    let device = device_on(AdapterSelection::Default);
    for name in ["a\"b", "a\nb", "a\rb"] {
        let module = device
            .load_module_from_source(name, "float same(float x) { return x; }")
            .expect("the module loads");
        let error = module
            .function("same")
            .expect_err("no import can name the module");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let text = error.to_string();
        assert!(
            text.contains(&format!("the module is named {name:?}")),
            "{text}"
        );
        assert!(!text.contains("`same`"), "{text}");
    }
}

/// Writes a module that imports `dependency.slang` into an empty directory
/// for the test `test`, and returns the paths of both files.
#[expect(
    clippy::expect_used,
    reason = "the helper fails the test when it cannot write the files"
)]
fn importing_module(test: &str) -> [PathBuf; 2] {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    fs::create_dir_all(&directory).expect("the directory is created");
    let [module, dependency] =
        ["importing.slang", "dependency.slang"].map(|name| directory.join(name));
    fs::write(
        &module,
        "import dependency;\nfloat outer(float x) { return inner(x); }\n",
    )
    .expect("the module is written");
    fs::write(&dependency, "float inner(float x) { return x; }\n").expect("the import is written");
    [module, dependency]
}

#[cfg(feature = "wgpu")]
#[test]
fn the_first_successful_lookup_reads_the_imported_files_again() -> slango::Result<()> {
    let [path, dependency] = importing_module("function_lookup_reads_again");
    let module = device_on(AdapterSelection::Default).load_module(&path)?;
    fs::write(&dependency, "float inner(float x) { return missing; }\n")
        .expect("the import breaks");
    let error = module
        .function("outer")
        .expect_err("the imported file no longer compiles");
    assert_eq!(error.kind(), ErrorKind::Compile);
    fs::write(&dependency, "float inner(float x) { return -x; }\n").expect("the import is mended");
    assert_eq!(module.function("outer")?.name(), "outer");
    fs::remove_file(&dependency).expect("the import is removed");
    assert_eq!(module.clone().function("outer")?.name(), "outer");
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_lookup_reads_no_file_again() -> slango::Result<()> {
    let [path, dependency] = importing_module("function_lookup_reads_no_file");
    let module = device_on(AdapterSelection::Default).load_module(&path)?;
    fs::remove_file(&dependency).expect("the import is removed");
    assert_eq!(module.function("outer")?.name(), "outer");
    Ok(())
}

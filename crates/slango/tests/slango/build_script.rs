use std::cell::RefCell;

include!("../../neural_source.rs");

/// A host with the environment variables `vars` and the files `files` of the
/// module, by the name without its extension, which keeps what the logic
/// writes, or refuses to write with `read_only`.
#[derive(Default)]
struct FakeHost<'a> {
    vars: &'a [(&'a str, &'a str)],
    files: &'a [(&'a str, &'a str)],
    read_only: bool,
    written: RefCell<Vec<(PathBuf, String)>>,
}

impl Host for FakeHost<'_> {
    fn var(&self, name: &str) -> Option<OsString> {
        let (_, value) = self.vars.iter().find(|(var, _)| *var == name)?;
        Some(OsString::from(value))
    }

    fn read(&self, path: &Path) -> io::Result<String> {
        self.files
            .iter()
            .find(|(name, _)| path == file(name))
            .map(|(_, text)| (*text).to_owned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file"))
    }

    fn write(&self, path: &Path, text: &str) -> io::Result<()> {
        if self.read_only {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "no permission",
            ));
        }
        self.written
            .borrow_mut()
            .push((path.to_owned(), text.to_owned()));
        Ok(())
    }
}

const VARS: [(&str, &str); 3] = [
    ("CARGO_FEATURE_NEURAL", "1"),
    ("DEP_SLANG_SRC_ROOT", "/tmp/slang"),
    ("OUT_DIR", "/tmp/out"),
];

const FILES: [(&str, &str); 2] = [("neural", "__include \"a\";\n"), ("a", "int a;\n")];

/// Joins the module whose files are `files`.
fn joined(files: &[(&str, &str)]) -> Result<Joined, BuildError> {
    let host = FakeHost {
        files,
        ..FakeHost::default()
    };
    join(&host, Path::new("/tmp/slang"))
}

fn file(name: &str) -> PathBuf {
    Path::new("/tmp/slang")
        .join(NEURAL_DIR)
        .join(format!("{name}.slang"))
}

/// Asserts that the join of `files` fails with a message that names the file
/// `name` and holds `text`.
fn assert_fails(files: &[(&str, &str)], name: &str, text: &str) {
    let BuildError(message) = joined(files).expect_err("the join fails");
    let path = file(name).display().to_string();
    assert!(
        message.contains(&path) && message.contains(text),
        "`{message}` names `{path}` and holds `{text}`"
    );
}

#[test]
fn join_replaces_each_include_by_the_text_of_its_file_in_order() {
    let module = joined(&[
        (
            "neural",
            "[ExperimentalModule]\nmodule neural;\n\n__include \"first-part\";\n// between\n__include second;\n",
        ),
        ("first-part", "struct First {}\n"),
        ("second", "struct Second {}"),
    ])
    .expect("the module joins");
    assert_eq!(
        module,
        Joined {
            text: "[ExperimentalModule]\nmodule neural;\n\nstruct First {}\n// between\nstruct Second {}\n"
                .to_owned(),
            files: vec![file("neural"), file("first-part"), file("second")],
        }
    );
}

#[test]
fn join_leaves_out_the_unit_tests_and_the_lines_that_name_the_module() {
    let module = joined(&[
        (
            "neural",
            "module neural;\n__include \"a\";\n__include \"b\";\n#ifdef UNIT_TEST\n__include \"unit-test/c\";\n#endif\nint last;\n",
        ),
        ("a", "implementing neural;\n__include b;\n__include \"b\";\nint a;\n"),
        ("b", "#ifdef OTHER\nint b;\n#endif\n"),
    ])
    .expect("the module joins");
    assert_eq!(
        module.text,
        "module neural;\nint a;\n#ifdef OTHER\nint b;\n#endif\nint last;\n"
    );
}

#[test]
fn join_ends_each_line_with_a_line_feed() {
    let module = joined(&[
        (
            "neural",
            "__include \"a\";\r\n#ifdef UNIT_TEST\r\nint c;\r\n#endif\r\n",
        ),
        ("a", "implementing neural;\r\nint a;\r\n"),
    ])
    .expect("the module joins");
    assert_eq!(module.text, "int a;\n");
}

#[test]
fn join_fails_with_the_path_of_a_missing_file() {
    assert_fails(&[], "neural", "no such file");
    assert_fails(&[("neural", "__include \"a\";")], "a", "no such file");
}

#[test]
fn join_fails_with_the_path_of_an_include_of_another_form() {
    for line in [
        "__include \"a\"",
        "__include \"a;",
        "__include;",
        "__include \"unit-test/a\";",
        "__include a; // the first",
    ] {
        assert_fails(&[("neural", line)], "neural", line);
        assert_fails(&[("neural", "__include \"a\";"), ("a", line)], "a", line);
    }
}

#[test]
fn join_fails_when_a_part_includes_a_file_that_the_module_does_not() {
    assert_fails(
        &[("neural", "__include \"a\";"), ("a", "__include b;")],
        "a",
        "includes `b`",
    );
}

#[test]
fn join_fails_when_the_unit_tests_have_no_end() {
    assert_fails(
        &[("neural", "int first;\n#ifdef UNIT_TEST\nint last;\n")],
        "neural",
        "has no line `#endif`",
    );
}

#[test]
fn a_build_without_the_feature_reads_and_writes_nothing() {
    let host = FakeHost::default();
    assert_eq!(
        embed(&host),
        Ok(vec![
            "cargo::rerun-if-changed=build.rs".to_owned(),
            "cargo::rerun-if-changed=neural_source.rs".to_owned(),
        ])
    );
    assert_eq!(host.written.into_inner(), []);
}

#[test]
fn a_build_with_the_feature_writes_the_module_and_watches_each_file() {
    let host = FakeHost {
        vars: &VARS,
        files: &FILES,
        ..FakeHost::default()
    };
    let instructions = embed(&host).expect("the module is embedded");
    let watched = |path: &Path| format!("cargo::rerun-if-changed={}", path.display());
    assert_eq!(
        instructions,
        [
            watched(Path::new("build.rs")),
            watched(Path::new("neural_source.rs")),
            watched(&file("neural")),
            watched(&file("a")),
        ]
    );
    assert_eq!(
        host.written.into_inner(),
        [(
            Path::new("/tmp/out").join("neural.slang"),
            "int a;\n".to_owned()
        )]
    );
}

#[test]
fn a_build_with_the_feature_fails_with_the_name_of_an_unset_variable() {
    for name in ["DEP_SLANG_SRC_ROOT", "OUT_DIR"] {
        let vars: Vec<_> = VARS.into_iter().filter(|(var, _)| *var != name).collect();
        let host = FakeHost {
            vars: &vars,
            files: &FILES,
            ..FakeHost::default()
        };
        let BuildError(message) = embed(&host).expect_err("the variable is missing");
        assert!(
            message.starts_with(&format!("{name} is not set")),
            "{message}"
        );
        assert_eq!(host.written.into_inner(), []);
    }
}

#[test]
fn a_build_with_the_feature_fails_when_a_file_cannot_be_read_or_written() {
    let host = FakeHost {
        vars: &VARS,
        ..FakeHost::default()
    };
    let BuildError(message) = embed(&host).expect_err("the module has no file");
    assert!(message.contains("no such file"), "{message}");
    let host = FakeHost {
        vars: &VARS,
        files: &FILES,
        read_only: true,
        ..FakeHost::default()
    };
    let BuildError(message) = embed(&host).expect_err("the output cannot be written");
    assert!(
        message.starts_with("cannot write ") && message.ends_with("no permission"),
        "{message}"
    );
}

//! The compile errors of the generated code of a Slang file that includes
//! files, which only a program on the backend `rhi` gets.

use std::path::Path;
use std::process::Command;

#[test]
fn a_program_with_a_shader_that_includes_files_does_not_compile_and_names_each_file() {
    let mut features = vec!["rhi"];
    for (enabled, feature) in [
        (cfg!(feature = "optix"), "optix"),
        (cfg!(feature = "vendored"), "vendored"),
    ] {
        if enabled {
            features.push(feature);
        }
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace holds the package");
    let output = Command::new(env!("CARGO"))
        .current_dir(workspace)
        .args([
            "build",
            "--offline",
            "--color=never",
            "--no-default-features",
        ])
        .args(["--package", env!("CARGO_PKG_NAME"), "--test", "includes"])
        .args(["--features", &features.join(",")])
        .output()
        .expect("cargo starts");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    let errors: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("error: the Slang file"))
        .collect();
    assert_eq!(errors.len(), 2, "{stderr}");
    for file in ["part.slang", "textual.slang"] {
        assert!(
            errors
                .iter()
                .any(|error| error.contains("includes.slang` includes the file")
                    && error.contains(&format!("{file}` with `#include` or `__include`"))
                    && error.ends_with("so make the included file a module and `import` it")),
            "{stderr}"
        );
    }
}

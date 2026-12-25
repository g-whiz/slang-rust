//! The tests of sessions, targets, and compiler options against the Slang
//! library of the Vulkan SDK of the build.

use slang_compiler::{
    CompileTarget, CompilerOptions, DebugInfoLevel, ErrorKind, FloatingPointMode, GlobalSession,
    LanguageVersion, LineDirectiveMode, MatrixLayoutMode, Operation, OptimizationLevel, OptionName,
    Session, SessionBuilder, Target, Toggle,
};
use slang_compiler_sys::{BUILD_INFO, CompilerOptionName, ISession};

fn spirv() -> Target {
    Target::new(CompileTarget::Spirv)
}

fn every_typed_option() -> CompilerOptions {
    every_typed_option_of_a_target()
        .language_version(LanguageVersion::V2026)
        .warnings_as_errors("30081")
        .enable_warnings("30081")
        .disable_warning("30081")
}

fn every_typed_option_of_a_target() -> CompilerOptions {
    CompilerOptions::new()
        .optimization(OptimizationLevel::High)
        .debug_info(DebugInfoLevel::Minimal)
        .floating_point_mode(FloatingPointMode::Precise)
        .line_directive_mode(LineDirectiveMode::None)
        .vulkan_use_entry_point_name(Toggle::On)
        .emit_spirv_directly(Toggle::On)
        .skip_spirv_validation(Toggle::Off)
        .glsl_force_scalar_layout(Toggle::On)
        .force_dx_layout(Toggle::Off)
        .force_c_layout(Toggle::Off)
        .preserve_parameters(Toggle::On)
}

fn four_targets(global: &GlobalSession) -> SessionBuilder {
    Session::builder(global)
        .target(
            spirv()
                .profile("spirv_1_5")
                .capability("spvInt64Atomics")
                .options(every_typed_option_of_a_target()),
        )
        .target(Target::new(CompileTarget::Wgsl))
        .target(Target::new(CompileTarget::Hlsl).profile("sm_6_5"))
        .target(Target::new(CompileTarget::Metal))
}

fn assert_rejected(builder: SessionBuilder, kind: ErrorKind, text: &str) {
    let error = builder.build().err();
    assert!(
        error.is_some(),
        "the session was created from an invalid setting"
    );
    if let Some(error) = error {
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.operation(), Operation::CreateSession);
        assert_eq!(error.code(), None);
        assert!(error.diagnostics().is_empty());
        assert!(error.to_string().contains(text), "{error}");
    }
}

/// Shows only that the recorded Slang accepts a session descriptor that holds
/// every setting, and creates the session. The test loads no module, so it
/// observes no effect of any setting on what Slang compiles.
#[test]
fn a_session_with_four_targets_and_every_setting_is_created() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let uniformity =
        OptionName::new(CompilerOptionName::ValidateUniformity).expect("a stored option");
    // SAFETY: the recorded Slang reads `ValidateUniformity` with
    // `getBoolOption`, from the first integer of the entry, and any value is
    // valid for it.
    let options = unsafe { every_typed_option().set_int(uniformity, 1, 0) };
    let session = four_targets(&global)
        .search_path("/tmp/slang-compiler-shaders")
        .search_path("relative/shaders")
        .define("BLOCK_SIZE", "64")
        .matrix_layout_mode(MatrixLayoutMode::ColumnMajor)
        .use_up_to_date_binary_module(Toggle::On)
        .options(options)
        .build()
        .expect("Slang creates the session");
    assert_eq!(session.target_count(), 4);
    assert_eq!(session.global_session().as_raw(), global.as_raw());
}

#[test]
fn target_index_accepts_each_target_and_rejects_the_position_past_the_end() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let session = four_targets(&global)
        .build()
        .expect("Slang creates the session");
    for position in 0..4 {
        let index = session.target_index(position).expect("the target exists");
        assert_eq!(session.target_index(position).ok(), Some(index));
        assert_eq!(index.get(), position);
    }
    assert_ne!(session.target_index(0).ok(), session.target_index(3).ok());
    for position in [4, usize::MAX] {
        let error = session
            .target_index(position)
            .expect_err("no target at this position");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::SelectTarget);
        assert_eq!(error.code(), None);
    }
}

#[test]
fn a_cloned_builder_keeps_its_settings_apart_from_those_of_the_original() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let shared = Session::builder(&global).target(spirv());
    let one = shared.clone().build().expect("Slang creates the session");
    let two = shared
        .target(spirv())
        .build()
        .expect("Slang creates the session");
    assert_eq!((one.target_count(), two.target_count()), (1, 2));
    assert_ne!(one.as_raw(), two.as_raw());
}

#[test]
fn build_without_a_target_fails_with_invalid_argument() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    assert_rejected(
        Session::builder(&global).search_path("/tmp"),
        ErrorKind::InvalidArgument,
        "no target",
    );
}

#[test]
fn build_rejects_a_nul_byte_in_each_kind_of_string() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let warnings = CompilerOptions::new().enable_warnings("30081\0");
    let define = OptionName::new(CompilerOptionName::MacroDefine).expect("a stored option");
    // SAFETY: Slang reads `MacroDefine` as two strings. The NUL byte stops
    // `build` before the options reach Slang.
    let target_options = unsafe { CompilerOptions::new().set_string(define, "NAME", "1\0") };
    let cases = [
        (
            Session::builder(&global)
                .target(spirv())
                .search_path("/tmp/a\0b"),
            "the search path",
        ),
        (
            Session::builder(&global)
                .target(spirv())
                .define("NAME\0", "1"),
            "the macro name",
        ),
        (
            Session::builder(&global)
                .target(spirv())
                .define("NAME", "\u{0}1"),
            "the macro value",
        ),
        (
            Session::builder(&global).target(spirv().profile("spirv_1_5\0")),
            "the profile",
        ),
        (
            Session::builder(&global).target(spirv().capability("spvInt64Atomics\0")),
            "the capability",
        ),
        (
            Session::builder(&global)
                .target(spirv())
                .options(warnings.clone()),
            "compiler option 21",
        ),
        (
            Session::builder(&global).target(spirv().options(target_options)),
            "compiler option 0",
        ),
    ];
    for (builder, text) in cases {
        assert_rejected(builder, ErrorKind::InvalidArgument, text);
    }
}

#[cfg(unix)]
#[test]
fn build_rejects_a_search_path_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let global = GlobalSession::new().expect("Slang creates a global session");
    let path = OsStr::from_bytes(b"/tmp/shaders-\xff");
    assert_rejected(
        Session::builder(&global).target(spirv()).search_path(path),
        ErrorKind::InvalidArgument,
        "not valid UTF-8",
    );
}

#[cfg(windows)]
#[test]
fn build_rejects_a_search_path_that_is_not_utf8() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let global = GlobalSession::new().expect("Slang creates a global session");
    let path = OsString::from_wide(&[u16::from(b's'), 0xD800, u16::from(b'x')]);
    assert_rejected(
        Session::builder(&global).target(spirv()).search_path(path),
        ErrorKind::InvalidArgument,
        "not valid UTF-8",
    );
}

#[test]
fn build_rejects_a_language_version_on_a_target_and_takes_it_on_the_session() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let options = CompilerOptions::new().language_version(LanguageVersion::V2026);
    assert_rejected(
        Session::builder(&global).target(spirv().profile("spirv_1_5").options(options.clone())),
        ErrorKind::InvalidArgument,
        "the options of target 0 set `LanguageVersion`, which the recorded Slang reads only \
         from the options of the session, so set it on the session instead",
    );
    let session = Session::builder(&global)
        .target(spirv().profile("spirv_1_5"))
        .options(options)
        .build()
        .expect("Slang creates the session");
    assert_eq!(session.target_count(), 1);
}

#[test]
fn build_rejects_a_profile_that_slang_does_not_know() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    assert_rejected(
        Session::builder(&global).target(spirv().profile("spirv_9_9")),
        ErrorKind::NotFound,
        "profile `spirv_9_9`",
    );
}

#[test]
fn build_rejects_a_capability_that_slang_does_not_know() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    assert_rejected(
        Session::builder(&global).target(spirv().capability("teleportation")),
        ErrorKind::NotFound,
        "capability `teleportation`",
    );
}

#[test]
fn a_session_keeps_its_global_session_alive_after_the_handle_is_dropped() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let session = Session::builder(&global)
        .target(spirv())
        .build()
        .expect("Slang creates the session");
    drop(global);
    assert_eq!(
        session.global_session().build_tag(),
        BUILD_INFO.slang_build_tag
    );
    session
        .global_session()
        .check_target_support(CompileTarget::Spirv)
        .expect("the global session still works");
}

/// Shows only that the recorded Slang accepts each of the four settings that
/// Slang takes from fields of the target descriptor, set on the session, on a
/// target, and on both. The test loads no module, so it observes no effect of
/// them on generated code.
#[test]
fn sessions_with_the_settings_of_the_target_descriptor_are_created() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let session_options = CompilerOptions::new()
        .floating_point_mode(FloatingPointMode::Fast)
        .line_directive_mode(LineDirectiveMode::None)
        .glsl_force_scalar_layout(Toggle::On)
        .emit_spirv_directly(Toggle::Off);
    let target_options = CompilerOptions::new()
        .floating_point_mode(FloatingPointMode::Precise)
        .line_directive_mode(LineDirectiveMode::Standard)
        .glsl_force_scalar_layout(Toggle::Off)
        .emit_spirv_directly(Toggle::On);
    let cases = [
        (session_options.clone(), CompilerOptions::default()),
        (CompilerOptions::default(), session_options.clone()),
        (session_options, target_options),
    ];
    for (session, target) in cases {
        let session = Session::builder(&global)
            .target(spirv().options(target.clone()))
            .target(Target::new(CompileTarget::Glsl).options(target))
            .target(Target::new(CompileTarget::Hlsl))
            .options(session)
            .build()
            .expect("Slang creates the session");
        assert_eq!(session.target_count(), 3);
    }
}

#[test]
fn into_raw_and_from_raw_hand_the_session_over() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let (raw, parent) = Session::builder(&global)
        .target(spirv())
        .target(Target::new(CompileTarget::Hlsl))
        .build()
        .expect("Slang creates the session")
        .into_raw();
    assert_eq!(parent.as_raw(), global.as_raw());
    // SAFETY: `raw` is a live session, because the test owns the reference
    // that `into_raw` gave up, and only this thread uses it.
    let raw_global = unsafe { ISession::getGlobalSession(raw.as_ptr()) };
    assert_eq!(raw_global, global.as_raw().as_ptr());
    // SAFETY: `raw` carries the one reference that `into_raw` gave up, of a
    // session of the Slang of the build that `parent` created with two targets, and
    // only this thread uses it.
    let session = unsafe { Session::from_raw(raw, parent, 2) };
    assert_eq!(session.as_raw(), raw);
    session
        .target_index(1)
        .expect("the session has two targets");
}

#[test]
fn the_global_session_of_into_raw_outlives_the_release_of_the_raw_session() {
    let global = GlobalSession::new().expect("Slang creates a global session");
    let (raw, parent) = Session::builder(&global)
        .target(spirv())
        .build()
        .expect("Slang creates the session")
        .into_raw();
    drop(global);
    // SAFETY: `raw` carries the one reference that `into_raw` gave up, of a
    // live session of the Slang of the build that only this thread uses, and
    // `parent` keeps its global session alive past this release.
    unsafe { ISession::release(raw.as_ptr()) };
    parent
        .check_target_support(CompileTarget::Spirv)
        .expect("the global session still works");
}

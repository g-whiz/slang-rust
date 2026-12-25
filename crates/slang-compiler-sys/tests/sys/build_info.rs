use slang_compiler_sys::{BUILD_INFO, Linkage, TargetSupport};

fn slang_identifiers(build_tag: &str) -> String {
    let (release, described) = build_tag.split_once('-').unwrap_or((build_tag, ""));
    let mut numbers: Vec<&str> = release.split('.').collect();
    if numbers.len() == 2 {
        numbers.push("0");
    }
    match described.split_once("-g") {
        Some((count, hash)) => format!("{}.{count}.g{hash}", numbers.join(".")),
        None => format!("{}.0", numbers.join(".")),
    }
}

#[test]
fn build_info_names_the_crate_version_the_slang_and_the_linkage_of_the_feature() {
    assert_ne!(BUILD_INFO.slang_build_tag, "");
    assert_eq!(
        BUILD_INFO.version,
        format!(
            "{}+slang.{}",
            env!("CARGO_PKG_VERSION"),
            slang_identifiers(BUILD_INFO.slang_build_tag)
        )
    );
    assert_eq!(
        matches!(BUILD_INFO.linkage, Linkage::Static { .. }),
        cfg!(feature = "vendored")
    );
    if let Linkage::Static { commit, .. } = BUILD_INFO.linkage {
        assert_eq!(commit.len(), 40, "{commit:?}");
        assert!(
            commit
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "{commit:?}"
        );
        if let Some((_, hash)) = BUILD_INFO.slang_build_tag.rsplit_once("-g") {
            assert!(hash.len() >= 9, "{hash}");
            assert!(commit.starts_with(hash), "{commit} {hash}");
        }
    }
    assert_eq!(BUILD_INFO.target_support, TargetSupport::Tested);
}

#[test]
fn the_linkage_of_the_build_displays_as_its_feature_selects() {
    assert_eq!(
        BUILD_INFO.linkage.to_string(),
        if cfg!(feature = "vendored") {
            "static"
        } else {
            "dynamic"
        }
    );
}

#[test]
fn target_support_displays_how_far_the_target_is_tested() {
    assert_eq!(TargetSupport::Tested.to_string(), "tested");
    assert_eq!(TargetSupport::TypeChecked.to_string(), "type-checked");
    assert_eq!(TargetSupport::Untested.to_string(), "untested");
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}

#[test]
fn build_info_linkage_and_target_support_are_send_sync_and_static() {
    assert_send_sync_static::<slang_compiler_sys::BuildInfo>();
    assert_send_sync_static::<Linkage>();
    assert_send_sync_static::<TargetSupport>();
}

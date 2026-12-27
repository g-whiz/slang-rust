use super::{check_filterable, group_entries};
use crate::call::{Entry, Plan, Source, Subject};
use crate::error::ErrorKind;
use crate::layout::{Binding, Resource, Usage};
use crate::texture::{TextureFacts, TextureFormat};

fn sampler(set: u32, index: u32) -> Binding {
    Binding {
        path: format!("sampler_{set}_{index}"),
        set,
        index,
        usage: Usage::Used,
        resource: Resource::PLAIN_SAMPLER,
    }
}

#[test]
fn entries_are_grouped_by_set_with_an_empty_group_for_a_set_between_used_sets() {
    let bindings = [sampler(0, 0), sampler(0, 1), sampler(0, 2), sampler(2, 0)];
    let plan = Plan {
        entries: vec![
            Entry {
                binding: 0,
                source: Source::Uniform(vec![1, 2, 3, 4]),
            },
            Entry {
                binding: 1,
                source: Source::Argument(2),
            },
            Entry {
                binding: 3,
                source: Source::Argument(3),
            },
        ],
        immediates: Vec::new(),
        addresses: Vec::new(),
        handles: Vec::new(),
        uses_heap: false,
    };
    assert_eq!(
        group_entries(&bindings, &plan),
        vec![
            vec![
                (0, &Source::Uniform(vec![1, 2, 3, 4])),
                (1, &Source::Argument(2)),
            ],
            vec![],
            vec![(0, &Source::Argument(3))],
        ]
    );
}

#[test]
fn a_plan_without_entries_has_no_groups() {
    let plan = Plan {
        entries: Vec::new(),
        immediates: Vec::new(),
        addresses: Vec::new(),
        handles: Vec::new(),
        uses_heap: false,
    };
    assert_eq!(
        group_entries(&[sampler(0, 0)], &plan),
        Vec::<Vec<(u32, &Source)>>::new()
    );
}

#[test]
fn a_depth_texture_is_invalid_and_one_that_the_device_cannot_filter_is_unsupported() {
    let subject = Subject::Kernel("shade");
    let check = |format, filterable| {
        check_filterable(
            subject,
            "image",
            &TextureFacts {
                format,
                filterable,
                ..TextureFacts::PLAIN
            },
        )
    };
    check(TextureFormat::Rgba32Float, true).expect("the device filters it");
    check(TextureFormat::R32Uint, false).expect("integers have a layout of their own");
    for (format, filterable, kind) in [
        (
            TextureFormat::Depth32Float,
            true,
            ErrorKind::InvalidArgument,
        ),
        (TextureFormat::Rgba32Float, false, ErrorKind::Unsupported),
    ] {
        let error = check(format, filterable).expect_err("no layout takes it");
        assert_eq!(error.kind(), kind);
        let text = error.to_string();
        assert!(
            text.contains("the parameter `image` of the kernel `shade`")
                && text.contains(&format!("{format:?}")),
            "{text}"
        );
    }
}

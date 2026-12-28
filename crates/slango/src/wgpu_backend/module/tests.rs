use std::path::{Path, PathBuf};

use super::{OwnedSource, rejection};
use crate::call::Subject;
use crate::error::ErrorKind;
use crate::layout::{Access, Binding, ElementType, KernelLayout, Resource, Scalar, Source, Usage};
use crate::texture::{TexelKind, TextureShape, TextureType};

fn binding(index: u32, usage: Usage, resource: Resource) -> Binding {
    Binding {
        path: format!("b{index}"),
        set: 0,
        index,
        usage,
        resource,
    }
}

#[test]
fn a_kernel_is_rejected_for_the_storage_buffers_that_it_uses_over_the_limit() {
    let storage = || Resource::StorageBuffer {
        pointees: Vec::new(),
        access: Access::ReadOnly,
        stride: 4,
        element: ElementType::Plain {
            scalar: Scalar::Float32,
            components: 1,
        },
    };
    let mut layout = KernelLayout {
        uses_heap: false,
        name: "sum".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            binding(0, Usage::Used, storage()),
            binding(1, Usage::Used, storage()),
            binding(2, Usage::Unused, storage()),
            binding(3, Usage::Used, Resource::PLAIN_SAMPLER),
        ],
        immediates: None,
        structures: Vec::new(),
    };
    let subject = Subject::Kernel("sum");
    assert_eq!(rejection(subject, &layout, false, 2), None);
    let refused = rejection(subject, &layout, false, 1).expect("the kernel uses two buffers");
    assert_eq!(refused.kind, ErrorKind::InvalidArgument);
    assert_eq!(
        refused.detail,
        "the kernel `sum` uses 2 storage buffers, and the device allows 1"
    );
    let called = Subject::Function("weigh");
    let refused = rejection(called, &layout, false, 1).expect("the kernel uses two buffers");
    assert_eq!(
        refused.detail,
        "the function `weigh` uses 2 storage buffers, and the device allows 1"
    );
    layout
        .bindings
        .push(binding(4, Usage::Used, Resource::AccelerationStructure));
    let refused = rejection(subject, &layout, false, 1).expect("wgpu traces no rays");
    assert_eq!(refused.kind, ErrorKind::Unsupported);
    let written = Resource::Texture(TextureType {
        shape: TextureShape::D2,
        kind: TexelKind::Float,
        access: Access::ReadWrite,
    });
    layout.bindings.truncate(1);
    layout
        .bindings
        .push(binding(1, Usage::Unused, written.clone()));
    assert_eq!(rejection(subject, &layout, false, 1), None);
    layout.bindings.push(binding(2, Usage::Used, written));
    let refused = rejection(subject, &layout, false, 1).expect("wgpu has no such texture");
    assert_eq!(refused.kind, ErrorKind::Unsupported);
}

#[test]
fn a_kept_source_names_its_files_from_the_working_directory_of_the_load() {
    let directory = std::env::current_dir().expect("the working directory");
    for (path, search_paths) in [
        (
            "shaders/a.slang",
            vec![PathBuf::from("shaders"), PathBuf::from("lib")],
        ),
        ("a.slang", vec![PathBuf::from(".")]),
        ("a.slang", Vec::new()),
    ] {
        let kept = OwnedSource::new(&Source {
            name: "a",
            path,
            text: "",
            search_paths: &search_paths,
        });
        let source = kept.source();
        assert_eq!(Path::new(source.path), directory.join(path));
        assert!(Path::new(source.path).is_absolute());
        assert_eq!(
            source.search_paths,
            search_paths
                .iter()
                .map(|path| directory.join(path))
                .collect::<Vec<PathBuf>>()
        );
    }
}

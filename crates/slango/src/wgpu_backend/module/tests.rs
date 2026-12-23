use std::path::Path;

use super::OwnedSource;
use crate::layout::Source;

mod gpu;

#[test]
fn a_kept_source_names_its_files_from_the_working_directory_of_the_load() {
    let directory = std::env::current_dir().expect("the working directory");
    for (path, search_path) in [
        ("shaders/a.slang", Some("shaders")),
        ("a.slang", Some(".")),
        ("a.slang", None),
    ] {
        let kept = OwnedSource::new(&Source {
            name: "a",
            path,
            text: "",
            search_path: search_path.map(Path::new),
        });
        let source = kept.source();
        assert_eq!(Path::new(source.path), directory.join(path));
        assert!(Path::new(source.path).is_absolute());
        assert_eq!(
            source.search_path,
            search_path
                .map(|search_path| directory.join(search_path))
                .as_deref()
        );
    }
}

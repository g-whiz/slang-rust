//! Joins Slang's module `slang.neural` from the source tree of `slang-src`
//! into one text in `OUT_DIR`, which the crate embeds, in a build with the
//! feature `neural`. In any other build, it only names the files whose change
//! runs it again.

include!("neural_source.rs");

struct System;

impl Host for System {
    fn var(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }

    fn read(&self, path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn write(&self, path: &Path, text: &str) -> io::Result<()> {
        std::fs::write(path, text)
    }
}

fn main() -> Result<(), BuildError> {
    for instruction in embed(&System)? {
        println!("{instruction}");
    }
    Ok(())
}

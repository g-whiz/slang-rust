use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const TARGET_OS: &str = "CARGO_CFG_TARGET_OS";
const TARGET_ENV: &str = "CARGO_CFG_TARGET_ENV";
const TARGET_ARCH: &str = "CARGO_CFG_TARGET_ARCH";
const TARGET_FEATURE: &str = "CARGO_CFG_TARGET_FEATURE";
const TARGET: &str = "TARGET";
const HOST: &str = "HOST";
const OUT_DIR: &str = "OUT_DIR";
const MANIFEST_DIR: &str = "CARGO_MANIFEST_DIR";
const NUM_JOBS: &str = "NUM_JOBS";
const LIBCLANG_PATH: &str = "LIBCLANG_PATH";
const CXX: &str = "CXX";
const SRC_ROOT: &str = "DEP_SLANG_SRC_ROOT";
const SRC_COMMIT: &str = "DEP_SLANG_SRC_COMMIT";
const SRC_BUILD_TAG: &str = "DEP_SLANG_SRC_BUILD_TAG";
const SRC_SHARED_DIR: &str = "DEP_SLANG_SRC_SHARED_DIR";
const SLANG_INCLUDE: &str = "DEP_SLANG_COMPILER_INCLUDE";
const SLANG_LIB: &str = "DEP_SLANG_COMPILER_LIB";
const SLANG_LINKAGE: &str = "DEP_SLANG_COMPILER_LINKAGE";
const SLANG_BUILD_TAG: &str = "DEP_SLANG_COMPILER_BUILD_TAG";
const CRATE_NAME: &str = env!("CARGO_PKG_NAME");
const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

const CMAKE_VARIABLES: [&str; 7] = [
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "LDFLAGS",
    "CMAKE_TOOLCHAIN_FILE",
    "MACOSX_DEPLOYMENT_TARGET",
];

const MSVC_TOOLS_VERSION: &str = "VCToolsVersion";
const MSVC_DEVELOPER_PROMPT: &str = "VCINSTALLDIR";
const MSVC_VARIABLES: [&str; 2] = [MSVC_DEVELOPER_PROMPT, MSVC_TOOLS_VERSION];

const NATIVE_FILES: [(&str, &str); 1] = [("CMakeLists.txt", include_str!("native/CMakeLists.txt"))];

const WRAPPERS_LIBRARY: &str = "slang-rhi-sys-wrappers";

const WRAPPERS_SOURCE: &str = "wrappers.cpp";

const LINUX_STATIC_LIBRARIES: [&str; 4] = [
    WRAPPERS_LIBRARY,
    "slang-rhi",
    "slang-rhi-vma",
    "slang-rhi-resources",
];

const WINDOWS_STATIC_LIBRARIES: [&str; 4] = [
    WRAPPERS_LIBRARY,
    "slang-rhi",
    "slang-rhi-d3d12ma",
    "slang-rhi-resources",
];

const PROBE_LIBRARY: &str = "slang-rhi-sys-abi-probe";

const PROBE_SOURCE: &str = "abi-probe.cpp";

const BINDINGS_FILE: &str = "bindings.rs";

const SYMBOLS_FILE: &str = "symbols.rs";

const RHI_HEADERS: [&str; 3] = ["external", "slang-rhi", "include"];

const LINUX_DYNAMIC_LIBRARIES: [&str; 3] = ["stdc++", "dl", "pthread"];

const CONFIG_HEADER: &str = "slang-rhi-config.h";

const BUILD_TARGETS: [&str; 3] = ["slang-rhi", PROBE_LIBRARY, WRAPPERS_LIBRARY];

const SUBPROJECT_DIR: &str = "slang-rhi";

const VULKAN_HEADERS: [&str; 2] = ["external", "vulkan"];

const CONFIGURE_OPTIONS: [&str; 2] = [
    "-DCMAKE_BUILD_TYPE=Release",
    "-DFETCHCONTENT_FULLY_DISCONNECTED=ON",
];

const VULKAN_HEADERS_OPTION: &str = "-DFETCHCONTENT_SOURCE_DIR_VULKAN_HEADERS";

const WINPIX_OPTION: &str = "-DFETCHCONTENT_SOURCE_DIR_WINPIX";

const WINPIX_DIR: &str = "winpix";

const FEATURE_OPTIONS: [(&str, &str); 3] = [
    ("CARGO_FEATURE_CUDA", "SLANG_RHI_SYS_CUDA"),
    ("CARGO_FEATURE_OPTIX", "SLANG_RHI_SYS_OPTIX"),
    ("CARGO_FEATURE_CPU", "SLANG_RHI_SYS_CPU"),
];

const LOG_TAIL_LINES: usize = 40;
const ENTRY_FOLDER: &str = "slang-rhi-sys";
const STAMP_TIME: Duration = Duration::from_hours(262_968);
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

trait Host {
    fn var(&self, name: &str) -> Option<OsString>;
    fn read(&self, path: &Path) -> io::Result<String>;
    fn kind(&self, path: &Path) -> io::Result<EntryKind>;
    fn run(&self, invocation: &Invocation) -> io::Result<Finished>;
    fn run_to_log(&self, invocation: &Invocation, log: &Path) -> Result<Exit, LoggedRunError>;
    fn list(&self, dir: &Path) -> io::Result<Vec<OsString>>;
    fn copy_file(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
    fn write(&self, path: &Path, text: &str) -> io::Result<()>;
    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn lock(&self, path: &Path) -> io::Result<()>;
    fn process_id(&self) -> u32;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn msvc_compiler(&self, target: &str) -> Option<MsvcCompiler>;
    fn generate(
        &self,
        rhi_headers: &Path,
        config_dir: &Path,
        slang_headers: &Path,
        target: &str,
    ) -> Result<Generated, GenerationError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Generated {
    bindings: String,
    symbols: String,
    abi_probe: Option<String>,
    wrappers: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GenerationErrorKind {
    Libclang,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GenerationError {
    kind: GenerationErrorKind,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Directory,
    File,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Invocation {
    program: String,
    args: Vec<String>,
    env: Vec<(OsString, OsString)>,
}

impl fmt::Display for Invocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.program)?;
        for arg in &self.args {
            write!(formatter, " {arg}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Exit {
    code: Option<i32>,
}

impl Exit {
    fn success(self) -> bool {
        self.code == Some(0)
    }

    fn status(self) -> String {
        self.code.map_or_else(
            || "no exit status, because a signal ended it".to_owned(),
            |code| format!("exit status {code}"),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Finished {
    exit: Exit,
    stdout: String,
    stderr: String,
}

enum LoggedRunError {
    Log(io::Error),
    Start(io::Error),
}

struct BuildError(String);

impl fmt::Debug for BuildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MsvcCompiler {
    path: PathBuf,
    env: Vec<(OsString, OsString)>,
}

struct Toolchain {
    identity: String,
    env: Vec<(OsString, OsString)>,
}

struct Platform {
    msvc: bool,
    static_libraries: &'static [&'static str],
    dynamic_libraries: &'static [&'static str],
    configure_options: Vec<String>,
}

impl Platform {
    fn archive(&self, library: &str) -> String {
        if self.msvc {
            format!("{library}.lib")
        } else {
            format!("lib{library}.a")
        }
    }

    fn cmake_path(&self, path: &Path) -> String {
        let text = path.display().to_string();
        if self.msvc {
            text.replace('\\', "/")
        } else {
            text
        }
    }
}

struct Source {
    root: PathBuf,
    clone: String,
    commit: String,
    build_tag: String,
    shared: PathBuf,
    slang_include: PathBuf,
}

struct Layout {
    out: PathBuf,
    build: PathBuf,
    lib: PathBuf,
    config_dir: PathBuf,
    config_header: PathBuf,
    probe: PathBuf,
    wrappers: PathBuf,
    log: PathBuf,
    winpix: PathBuf,
}

impl Layout {
    fn new(out: &Path) -> Self {
        let build = out.join("build");
        let config_dir = build.join(SUBPROJECT_DIR).join("include");
        Self {
            out: out.to_path_buf(),
            config_header: config_dir.join(CONFIG_HEADER),
            config_dir,
            probe: build.join(PROBE_SOURCE),
            wrappers: build.join(WRAPPERS_SOURCE),
            build,
            lib: out.join("lib"),
            log: out.join("build.log"),
            winpix: out.join(WINPIX_DIR),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryState {
    Missing,
    Complete,
    Unusable,
}

fn configure(host: &impl Host, directives: &mut Vec<String>) -> Result<(), BuildError> {
    for name in CMAKE_VARIABLES
        .into_iter()
        .chain(MSVC_VARIABLES)
        .chain([LIBCLANG_PATH])
    {
        directives.push(format!("cargo::rerun-if-env-changed={name}"));
    }
    let target = required(host, TARGET)?;
    let host_triple = required(host, HOST)?;
    let platform = platform(host, &target, &host_triple)?;
    let source = read_source(host)?;
    let out = cargo_path(host, OUT_DIR, "build slang-rhi")?;
    let native = cargo_path(host, MANIFEST_DIR, "find the wrapper project")?.join("native");
    check_success(host, &command("ninja", &["--version"]), &platform)?;
    let toolchain = toolchain(host, &target, &platform)?;
    let cmake_version = first_line(
        host,
        &cmake(vec!["--version".to_owned()], &toolchain),
        &platform,
    )?;
    let layout = Layout::new(&out);
    let build = Build {
        layout: &layout,
        platform: &platform,
        toolchain: &toolchain,
    };
    run_configure_step(host, &build, &source, &native)?;
    let generated = generate(host, &source, &layout.config_dir, &target)?;
    let Some(probe) = &generated.abi_probe else {
        return Err(BuildError(format!(
            "the binding generator returned no ABI probe for the target {target}, so the build cannot check the layout of the bindings against the compiler that builds slang-rhi"
        )));
    };
    let Some(wrappers) = &generated.wrappers else {
        return Err(BuildError(format!(
            "the binding generator returned no wrapper functions for the target {target}, so the build cannot make the methods that take or return an aggregate by value callable"
        )));
    };
    let config = host
        .read(&layout.config_header)
        .map_err(|error| file_error("read", &layout.config_header, &error))?;
    let inputs = entry_inputs(
        host,
        &EntryInputs {
            source: &source,
            target: &target,
            platform: &platform,
            compiler: &toolchain.identity,
            cmake_version: &cmake_version,
            probe,
            wrappers,
            config: &config,
        },
    );
    let entries = source.shared.join(ENTRY_FOLDER);
    let key = fnv1a(inputs.as_bytes());
    let lock = entries.join(format!("{key}.lock"));
    host.lock(&lock)
        .map_err(|error| shared_error("lock", &lock, &error))?;
    let entry = entries.join(&key);
    directives.push(format!(
        "cargo::rerun-if-changed={}",
        entry.join("stamp").display()
    ));
    let state = entry_state(host, &entry, &inputs, &platform)?;
    if state != EntryState::Complete {
        build_libraries(host, &build, probe, wrappers)?;
        store_entry(
            host,
            &entries,
            &key,
            &build,
            &inputs,
            state == EntryState::Unusable,
        )?;
    }
    write_file(host, &layout.out.join(BINDINGS_FILE), &generated.bindings)?;
    write_file(host, &layout.out.join(SYMBOLS_FILE), &generated.symbols)?;
    let lib = entry.join("lib");
    directives.push(format!("cargo::rustc-link-search=native={}", lib.display()));
    for library in platform.static_libraries {
        directives.push(format!("cargo::rustc-link-lib=static={library}"));
    }
    for library in platform.dynamic_libraries {
        directives.push(format!("cargo::rustc-link-lib=dylib={library}"));
    }
    directives.push(format!(
        "cargo::rustc-link-arg-tests={}",
        lib.join(platform.archive(PROBE_LIBRARY)).display()
    ));
    Ok(())
}

fn generate(
    host: &impl Host,
    source: &Source,
    config_dir: &Path,
    target: &str,
) -> Result<Generated, BuildError> {
    let rhi_headers = tree_path(&source.root, &RHI_HEADERS);
    host.generate(&rhi_headers, config_dir, &source.slang_include, target)
        .map_err(|error| {
            let advice = match error.kind {
                GenerationErrorKind::Libclang => format!(
                    " slang-rhi-sys generates its bindings with libclang in every build, so install libclang or set {LIBCLANG_PATH} to the directory that holds it."
                ),
                GenerationErrorKind::Other => String::new(),
            };
            BuildError(format!(
                "cannot generate the slang-rhi bindings from {} for the target {target}: {}.{advice}",
                rhi_headers.display(),
                error.message
            ))
        })
}

fn tree_path(root: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

fn directive_safe_path(value: &OsStr) -> Option<PathBuf> {
    value
        .to_str()
        .filter(|text| !text.contains(['\n', '\r']) && Path::new(text).is_absolute())
        .map(PathBuf::from)
}

fn quoted(value: &OsStr) -> String {
    format!("\"{}\"", value.to_string_lossy().escape_debug())
}

fn path_problem(name: &str, value: &OsStr) -> String {
    format!(
        "{name} is {}, which is not an absolute path in UTF-8 without line breaks",
        quoted(value)
    )
}

fn cargo_path(host: &impl Host, name: &str, purpose: &str) -> Result<PathBuf, BuildError> {
    let value = host.var(name);
    let problem = match &value {
        None => format!("{name} is not set"),
        Some(value) => match directive_safe_path(value) {
            Some(path) => return Ok(path),
            None => path_problem(name, value),
        },
    };
    Err(BuildError(format!(
        "{problem}, so the build has no directory in which to {purpose}. Cargo sets {name}, so build the crate through Cargo, with a target directory whose path is UTF-8."
    )))
}

fn read_source(host: &impl Host) -> Result<Source, BuildError> {
    let root = metadata_path(host, SRC_ROOT)?;
    let clone = root
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| {
            metadata_error(&format!(
                "{SRC_ROOT} is {}, which is not the tree of a clone entry",
                quoted(root.as_os_str())
            ))
        })?;
    let commit = metadata_text(host, SRC_COMMIT)?;
    let build_tag = metadata_text(host, SRC_BUILD_TAG)?;
    let shared = metadata_path(host, SRC_SHARED_DIR)?;
    let slang_include = metadata_path(host, SLANG_INCLUDE)?;
    metadata_path(host, SLANG_LIB)?;
    metadata_text(host, SLANG_BUILD_TAG)?;
    let linkage = metadata_text(host, SLANG_LINKAGE)?;
    if linkage != "static" {
        return Err(metadata_error(&format!(
            "{SLANG_LINKAGE} is {}, not \"static\"",
            quoted(OsStr::new(&linkage))
        )));
    }
    Ok(Source {
        root,
        clone,
        commit,
        build_tag,
        shared,
        slang_include,
    })
}

fn metadata_path(host: &impl Host, name: &str) -> Result<PathBuf, BuildError> {
    let value = host.var(name);
    value
        .as_deref()
        .and_then(directive_safe_path)
        .ok_or_else(|| {
            metadata_error(&value.map_or_else(
                || format!("{name} is not set"),
                |value| path_problem(name, &value),
            ))
        })
}

fn metadata_text(host: &impl Host, name: &str) -> Result<String, BuildError> {
    let value = host.var(name);
    value
        .as_deref()
        .and_then(OsStr::to_str)
        .filter(|text| !text.is_empty() && !text.contains(['\n', '\r']))
        .map(str::to_owned)
        .ok_or_else(|| {
            metadata_error(&value.map_or_else(
                || format!("{name} is not set"),
                |value| {
                    format!(
                        "{name} is {}, which is not one line of UTF-8 text",
                        quoted(&value)
                    )
                },
            ))
        })
}

fn metadata_error(problem: &str) -> BuildError {
    BuildError(format!(
        "{problem}, so the build of slang-rhi has no valid source tree or Slang. The build reads the Slang source tree and the shared folder from the metadata of slang-src, and the headers of the statically linked Slang from the metadata of slang-compiler-sys with its feature `vendored`. Cargo passes that metadata only to a direct dependent, so the crate has to depend on slang-src and on slang-compiler-sys with the feature `vendored` directly."
    ))
}

fn required(host: &impl Host, name: &str) -> Result<String, BuildError> {
    host.var(name)
        .map(|value| value.to_string_lossy().into_owned())
        .ok_or_else(|| {
            BuildError(format!(
                "{name} is not set, so the build of slang-rhi cannot compare the target with the host. Cargo sets {name}, so build the crate through Cargo."
            ))
        })
}

fn platform(host: &impl Host, target: &str, host_triple: &str) -> Result<Platform, BuildError> {
    let text = |name: &str| {
        host.var(name)
            .map_or_default(|value| value.to_string_lossy().into_owned())
    };
    let mut platform = match (
        text(TARGET_OS).as_str(),
        text(TARGET_ENV).as_str(),
        text(TARGET_ARCH).as_str(),
    ) {
        ("linux", "gnu", _) => Platform {
            msvc: false,
            static_libraries: &LINUX_STATIC_LIBRARIES,
            dynamic_libraries: &LINUX_DYNAMIC_LIBRARIES,
            configure_options: Vec::new(),
        },
        ("windows", "msvc", "x86_64") => {
            let crt_static = text(TARGET_FEATURE)
                .split(',')
                .any(|feature| feature == "crt-static");
            Platform {
                msvc: true,
                static_libraries: &WINDOWS_STATIC_LIBRARIES,
                dynamic_libraries: &[],
                configure_options: vec![format!(
                    "-DCMAKE_MSVC_RUNTIME_LIBRARY={}",
                    if crt_static {
                        "MultiThreaded"
                    } else {
                        "MultiThreadedDLL"
                    }
                )],
            }
        }
        _ => {
            return Err(BuildError(format!(
                "the target {target} is neither Linux with the GNU C library nor x86_64 Windows with the Microsoft toolchain, and slang-rhi-sys builds slang-rhi only for these: its Vulkan backend for Linux with the GNU C library and its Direct3D 12 backend for x86_64 Windows with the Microsoft toolchain. Build for one of these targets."
            )));
        }
    };
    if target != host_triple {
        return Err(BuildError(format!(
            "the target {target} differs from the host {host_triple}, and the build of slang-rhi cannot cross-compile, because the Slang that it links is built from source for the host only. Build on a host of the target."
        )));
    }
    platform
        .configure_options
        .extend(FEATURE_OPTIONS.iter().map(|(variable, option)| {
            let value = if host.var(variable).is_some() {
                "ON"
            } else {
                "OFF"
            };
            format!("-D{option}={value}")
        }));
    Ok(platform)
}

fn command(program: &str, args: &[&str]) -> Invocation {
    Invocation {
        program: program.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: Vec::new(),
    }
}

fn cmake(args: Vec<String>, toolchain: &Toolchain) -> Invocation {
    Invocation {
        program: "cmake".to_owned(),
        args,
        env: toolchain.env.clone(),
    }
}

fn first_line(
    host: &impl Host,
    invocation: &Invocation,
    platform: &Platform,
) -> Result<String, BuildError> {
    let finished = check_success(host, invocation, platform)?;
    Ok(finished
        .stdout
        .lines()
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_owned())
}

fn toolchain(host: &impl Host, target: &str, platform: &Platform) -> Result<Toolchain, BuildError> {
    if platform.msvc {
        let compiler = host
            .msvc_compiler(target)
            .ok_or_else(|| msvc_error(host, target))?;
        return Ok(Toolchain {
            identity: compiler.path.display().to_string(),
            env: compiler.env,
        });
    }
    let value = host
        .var(CXX)
        .map_or_default(|value| value.to_string_lossy().into_owned());
    Ok(Toolchain {
        identity: first_line(host, &compiler_probe(host, &value), platform)?,
        env: Vec::new(),
    })
}

fn msvc_error(host: &impl Host, target: &str) -> BuildError {
    let shown = |name: &str| {
        host.var(name)
            .map_or_else(|| "not set".to_owned(), |value| quoted(&value))
    };
    BuildError(format!(
        "cannot find the Microsoft C++ compiler cl.exe for the target {target}. The build of slang-rhi runs CMake with Ninja, which needs the environment of the Microsoft toolchain, so the build script looked for cl.exe first in the environment of a developer command prompt, which VCINSTALLDIR marks and which is {}, and then in every installation of Visual Studio 2015 or later that the Visual Studio setup configuration or the registry lists, limited to the toolset that VCToolsVersion names, which is {}, and found none. Install Visual Studio or its Build Tools with the workload for desktop development with C++.",
        shown(MSVC_DEVELOPER_PROMPT),
        shown(MSVC_TOOLS_VERSION)
    ))
}

fn compiler_probe(host: &impl Host, value: &str) -> Invocation {
    let value = value.trim();
    if value.is_empty() {
        return command("c++", &["--version"]);
    }
    if matches!(host.kind(Path::new(value)), Ok(EntryKind::File)) {
        return command(value, &["--version"]);
    }
    let mut words: Vec<&str> = value.split_ascii_whitespace().collect();
    let program = words.remove(0);
    words.push("--version");
    command(program, &words)
}

fn native_files_hash() -> String {
    let mut bytes = Vec::new();
    for (name, text) in NATIVE_FILES {
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(0);
    }
    fnv1a(&bytes)
}

fn key_options(platform: &Platform) -> Vec<String> {
    let mut options: Vec<String> = CONFIGURE_OPTIONS
        .iter()
        .map(|option| (*option).to_owned())
        .collect();
    options.push(format!(
        "{VULKAN_HEADERS_OPTION}={}",
        VULKAN_HEADERS.join("/")
    ));
    if platform.msvc {
        options.push(format!("{WINPIX_OPTION}=<empty directory>"));
    }
    options.extend(platform.configure_options.iter().cloned());
    options
}

struct EntryInputs<'a> {
    source: &'a Source,
    target: &'a str,
    platform: &'a Platform,
    compiler: &'a str,
    cmake_version: &'a str,
    probe: &'a str,
    wrappers: &'a str,
    config: &'a str,
}

fn entry_inputs(host: &impl Host, inputs: &EntryInputs<'_>) -> String {
    let mut lines = vec![
        format!("crate={CRATE_NAME} {CRATE_VERSION}"),
        format!("files={}", native_files_hash()),
        format!("clone={}", inputs.source.clone),
        format!("commit={}", inputs.source.commit),
        format!("build_tag={}", inputs.source.build_tag),
        format!("target={}", inputs.target),
        format!("cmake={}", inputs.cmake_version),
    ];
    lines.extend(
        key_options(inputs.platform)
            .iter()
            .map(|option| format!("configure={option}")),
    );
    for name in CMAKE_VARIABLES.into_iter().chain([MSVC_TOOLS_VERSION]) {
        let value = host
            .var(name)
            .map_or_default(|value| value.to_string_lossy().into_owned());
        lines.push(format!("{name}={value}"));
    }
    lines.push(format!("compiler={}", inputs.compiler));
    lines.push(format!("config={}", fnv1a(inputs.config.as_bytes())));
    lines.push(format!("probe={}", fnv1a(inputs.probe.as_bytes())));
    lines.push(format!("wrappers={}", fnv1a(inputs.wrappers.as_bytes())));
    lines.join("\n") + "\n"
}

fn fnv1a(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
    });
    format!("{hash:016x}")
}

fn entry_libraries(platform: &Platform) -> impl Iterator<Item = &'static str> {
    platform
        .static_libraries
        .iter()
        .copied()
        .chain([PROBE_LIBRARY])
}

fn entry_files(platform: &Platform) -> impl Iterator<Item = PathBuf> {
    entry_libraries(platform)
        .map(|library| Path::new("lib").join(platform.archive(library)))
        .chain([Path::new("include").join(CONFIG_HEADER)])
}

fn entry_state(
    host: &impl Host,
    entry: &Path,
    inputs: &str,
    platform: &Platform,
) -> Result<EntryState, BuildError> {
    match host.kind(entry) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(EntryState::Missing),
        Err(error) => return Err(shared_error("inspect", entry, &error)),
        Ok(_) => {}
    }
    let same_inputs = host
        .read(&entry.join("inputs"))
        .is_ok_and(|text| text == inputs);
    let complete = same_inputs
        && entry_files(platform)
            .all(|file| matches!(host.kind(&entry.join(file)), Ok(EntryKind::File)));
    Ok(if complete {
        EntryState::Complete
    } else {
        EntryState::Unusable
    })
}

struct Build<'a> {
    layout: &'a Layout,
    platform: &'a Platform,
    toolchain: &'a Toolchain,
}

fn run_configure_step(
    host: &impl Host,
    build: &Build<'_>,
    source: &Source,
    native: &Path,
) -> Result<(), BuildError> {
    let Build {
        layout,
        platform,
        toolchain,
    } = build;
    write_file(host, &layout.log, "")?;
    remove_if_present(host, &layout.build.join("CMakeCache.txt"))?;
    let mut configure_args = vec![
        "-S".to_owned(),
        native.display().to_string(),
        "-B".to_owned(),
        layout.build.display().to_string(),
        "-G".to_owned(),
        "Ninja".to_owned(),
    ];
    configure_args.extend(CONFIGURE_OPTIONS.iter().map(|option| (*option).to_owned()));
    configure_args.push(format!(
        "{VULKAN_HEADERS_OPTION}={}",
        platform.cmake_path(&tree_path(&source.root, &VULKAN_HEADERS))
    ));
    if platform.msvc {
        match host.remove_dir_all(&layout.winpix) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(file_error("remove", &layout.winpix, &error));
            }
            _ => {}
        }
        host.create_dir(&layout.winpix)
            .map_err(|error| file_error("create", &layout.winpix, &error))?;
        configure_args.push(format!(
            "{WINPIX_OPTION}={}",
            platform.cmake_path(&layout.winpix)
        ));
    }
    configure_args.extend(platform.configure_options.iter().cloned());
    configure_args.push(format!(
        "-DSLANG_TREE_DIR={}",
        platform.cmake_path(&source.root)
    ));
    configure_args.push(format!(
        "-DSLANG_INCLUDE_DIR={}",
        platform.cmake_path(&source.slang_include)
    ));
    configure_args.push(format!(
        "-DCMAKE_ARCHIVE_OUTPUT_DIRECTORY={}",
        platform.cmake_path(&layout.lib)
    ));
    run_logged(
        host,
        &cmake(configure_args, toolchain),
        &layout.log,
        "configure",
        platform,
    )
}

fn build_libraries(
    host: &impl Host,
    build: &Build<'_>,
    probe: &str,
    wrappers: &str,
) -> Result<(), BuildError> {
    let Build {
        layout,
        platform,
        toolchain,
    } = build;
    write_file(host, &layout.probe, probe)?;
    write_file(host, &layout.wrappers, wrappers)?;
    let mut build_args = vec![
        "--build".to_owned(),
        layout.build.display().to_string(),
        "--target".to_owned(),
    ];
    build_args.extend(BUILD_TARGETS.iter().map(|target| (*target).to_owned()));
    if let Some(jobs) = host
        .var(NUM_JOBS)
        .and_then(|jobs| jobs.to_str()?.parse::<u32>().ok())
    {
        build_args.extend(["--parallel".to_owned(), jobs.to_string()]);
    }
    run_logged(
        host,
        &cmake(build_args, toolchain),
        &layout.log,
        "build",
        platform,
    )?;
    for file in built_files(layout, platform) {
        match host.kind(&file) {
            Ok(EntryKind::File) => {}
            Ok(_) => return Err(layout_error(&format!("{} is not a file", file.display()))),
            Err(error) => {
                return Err(layout_error(&format!(
                    "cannot access {}: {error}",
                    file.display()
                )));
            }
        }
    }
    Ok(())
}

fn built_files(layout: &Layout, platform: &Platform) -> Vec<PathBuf> {
    entry_libraries(platform)
        .map(|library| layout.lib.join(platform.archive(library)))
        .chain([layout.config_header.clone()])
        .collect()
}

fn store_entry(
    host: &impl Host,
    entries: &Path,
    key: &str,
    build: &Build<'_>,
    inputs: &str,
    replace: bool,
) -> Result<(), BuildError> {
    let Build {
        layout, platform, ..
    } = build;
    let prefix = format!("{key}.tmp-");
    let names = host
        .list(entries)
        .map_err(|error| shared_error("list", entries, &error))?;
    for name in names {
        let stale = name
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            });
        if stale {
            let path = entries.join(name);
            host.remove_dir_all(&path)
                .map_err(|error| shared_error("remove", &path, &error))?;
        }
    }
    let temporary = entries.join(format!("{prefix}{}", host.process_id()));
    for (from, to) in built_files(layout, platform)
        .into_iter()
        .zip(entry_files(platform))
    {
        let to = temporary.join(to);
        host.copy_file(&from, &to)
            .map_err(|error| shared_error(&format!("copy {} to", from.display()), &to, &error))?;
    }
    let inputs_file = temporary.join("inputs");
    host.write(&inputs_file, inputs)
        .map_err(|error| shared_error("write", &inputs_file, &error))?;
    let stamp = temporary.join("stamp");
    host.write(&stamp, "")
        .map_err(|error| shared_error("write", &stamp, &error))?;
    host.set_modified(&stamp, SystemTime::UNIX_EPOCH + STAMP_TIME)
        .map_err(|error| shared_error("set the modification time of", &stamp, &error))?;
    let entry = entries.join(key);
    if replace {
        host.remove_dir_all(&entry)
            .map_err(|error| shared_error("remove", &entry, &error))?;
    }
    host.rename(&temporary, &entry).map_err(|error| {
        shared_error(
            &format!("rename {} to", temporary.display()),
            &entry,
            &error,
        )
    })
}

fn run_logged(
    host: &impl Host,
    invocation: &Invocation,
    log: &Path,
    step: &str,
    platform: &Platform,
) -> Result<(), BuildError> {
    let exit = host
        .run_to_log(invocation, log)
        .map_err(|error| match error {
            LoggedRunError::Log(error) => file_error("open the log", log, &error),
            LoggedRunError::Start(error) => start_error(invocation, &error, platform),
        })?;
    if exit.success() {
        return Ok(());
    }
    let tail = match host.read(log) {
        Ok(text) => {
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(LOG_TAIL_LINES)..].join("\n")
        }
        Err(error) => format!("the log cannot be read: {error}"),
    };
    Err(BuildError(format!(
        "`{invocation}` failed with {}, so the {step} step of the build of slang-rhi failed. The full output is in {}, and it ends with these lines:\n{tail}",
        exit.status(),
        log.display()
    )))
}

fn check_success(
    host: &impl Host,
    invocation: &Invocation,
    platform: &Platform,
) -> Result<Finished, BuildError> {
    let finished = host
        .run(invocation)
        .map_err(|error| start_error(invocation, &error, platform))?;
    if finished.exit.success() {
        return Ok(finished);
    }
    Err(BuildError(format!(
        "`{invocation}` failed with {}: {}",
        finished.exit.status(),
        finished.stderr.trim()
    )))
}

fn start_error(invocation: &Invocation, error: &io::Error, platform: &Platform) -> BuildError {
    let needs = if platform.msvc {
        "CMake 3.22 or later, Ninja, and the Microsoft C++ compiler with the Windows SDK"
    } else {
        "CMake 3.22 or later, Ninja, and a C++20 compiler"
    };
    BuildError(format!(
        "cannot start {} for `{invocation}`: {error}. The build of slang-rhi needs {needs}. Install the missing program.",
        invocation.program
    ))
}

fn write_file(host: &impl Host, path: &Path, text: &str) -> Result<(), BuildError> {
    host.write(path, text)
        .map_err(|error| file_error("write", path, &error))
}

fn remove_if_present(host: &impl Host, path: &Path) -> Result<(), BuildError> {
    match host.remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(file_error("remove", path, &error))
        }
        _ => Ok(()),
    }
}

fn file_error(action: &str, path: &Path, error: &io::Error) -> BuildError {
    BuildError(format!(
        "cannot {action} {}: {error}. The build of slang-rhi keeps its build tree, its libraries, and its log under {OUT_DIR}.",
        path.display()
    ))
}

fn shared_error(action: &str, path: &Path, error: &io::Error) -> BuildError {
    BuildError(format!(
        "cannot {action} {}: {error}. The build keeps the libraries of slang-rhi that it built in the shared folder of the Cargo target directory, and removing the entry, or running cargo clean, when no build runs is safe.",
        path.display()
    ))
}

fn layout_error(problem: &str) -> BuildError {
    BuildError(format!(
        "the build of slang-rhi finished, but {problem}, so the build produced another layout than the one that this version of slang-rhi-sys expects. Check the source tree of slang-src."
    ))
}

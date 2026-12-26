use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slang_compiler::Diagnostics;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};
use crate::function;
use crate::layout::{Composition, Messages};
use crate::module::{Module, SourceFile};

mod compose;

pub(crate) use compose::{Part, Repeated, ambiguous_kernel};

const LOAD: &str = "load a Slang module";
const LINK: &str = "link Slang modules";

/// A set of Slang modules that stay loaded on one [`Device`], from which
/// [`LinkSession::link`] makes the [`Module`] of any combination.
///
/// Use this to run code that a user of a program writes, such as the material
/// of a renderer, together with the shaders of the program. The program loads
/// its own shaders once, loads each file of a user when it is chosen, and
/// links them. [`Device::load_module`] is simpler for a module that is
/// complete on its own.
///
/// A load runs only the front end of Slang, which checks the source, and
/// creates nothing on the device. A link generates the code of the entry
/// points and creates their kernels on the device. A later link in the same
/// session loads no module again, so it takes less time than the first load
/// and link.
///
/// A session has the settings of an ordinary load on its device: Slang
/// searches [`DeviceOptions::search_paths`](crate::DeviceOptions::search_paths)
/// for the files that a module imports. It keeps every module and every
/// linked result until its last handle is dropped, so a program that loads
/// many versions of a file starts a new session from time to time.
///
/// A session keeps the first text of every file that a module imported or
/// included. A module that is loaded later gets that text also when the file
/// has changed since, without a message, so a change to such a file needs a
/// new session.
///
/// The source of a module is trusted input, also when a user of the program
/// wrote it. A module runs with the rights of every other shader, and it can
/// replace each `extern` symbol of the program. Through `import` and
/// `#include`, Slang reads any file that the process can read, and some inputs
/// crash the process. With the feature `rhi`, no access to a buffer or an array
/// is checked against its bounds. A program that accepts modules from others
/// warns its user, or loads and links them in a process of their own.
///
/// Cloning a session is cheap and returns another handle to the same session.
/// A session keeps its [`Device`] alive.
///
/// A session is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because it holds objects of the Slang compiler,
/// which stay on one thread. This program does not compile, because a session
/// is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::LinkSession>();
/// ```
///
/// This program does not compile either, because a session is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::LinkSession>();
/// ```
///
/// # Examples
///
/// This example links a generic kernel with a type that another module
/// defines. The text of the second module stands for a file that a user
/// wrote. It needs a GPU driver or a software driver at run time, so it is
/// compiled but not run:
///
/// ```no_run
/// use slango::{Buffer, Device, DeviceOptions, LinkOptions, LinkSession, Specialization};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let session = LinkSession::new(&device)?;
/// let shapes = session.load_from_source(
///     "shapes",
///     r#"
///         interface IShape { float area(float size); }
///
///         RWStructuredBuffer<float> areas;
///
///         [shader("compute")]
///         [numthreads(1, 1, 1)]
///         void measure<S : IShape>(uint3 id : SV_DispatchThreadID)
///         {
///             S shape = {};
///             areas[id.x] = shape.area(float(id.x + 1));
///         }
///     "#,
/// )?;
/// let user = session.load_from_source(
///     "user",
///     r#"
///         import shapes;
///
///         struct Square : IShape
///         {
///             float area(float size) { return size * size; }
///         }
///     "#,
/// )?;
/// let options =
///     LinkOptions::new().with_specialization(Specialization::new("measure", ["Square"]));
/// let module = session.link(&[&shapes, &user], &options)?;
///
/// let areas = Buffer::<f32>::zeroed(&device, 4)?;
/// module
///     .kernel("measure")?
///     .call()
///     .bind("areas", &areas)
///     .dispatch([4, 1, 1])?;
/// assert_eq!(areas.read()?, [1.0, 4.0, 9.0, 16.0]);
/// # Ok::<(), slango::Error>(())
/// ```
#[derive(Clone)]
pub struct LinkSession {
    state: Rc<State>,
    thread_bound: PhantomData<*const ()>,
}

struct State {
    device: Device,
    inner: backend::LinkSession,
    /// The modules that the program loaded, by their names.
    modules: RefCell<HashMap<String, Rc<LoadedModule>>>,
    /// The paths that Slang takes no other text for: each file whose load
    /// failed, and each path that [`LinkSession::new_path`] returned.
    taken: RefCell<HashSet<PathBuf>>,
    /// The result of each link that succeeded.
    linked: RefCell<HashMap<LinkKey, Module>>,
}

/// What a link depends on: the names of its modules, in their order, each of
/// which names one module of the session, and its options.
#[derive(PartialEq, Eq, Hash)]
struct LinkKey {
    modules: Vec<String>,
    options: LinkOptions,
}

struct LoadedModule {
    name: String,
    /// The path that Slang has for the module.
    path: String,
    text: String,
    module: slang_compiler::Module,
    diagnostics: Diagnostics,
}

impl LinkSession {
    /// Creates a session without modules on `device`.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkSession`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Compile`] when Slang cannot
    /// create a session. With the feature `rhi`, the kind is
    /// [`ErrorKind::Backend`] when slang-rhi cannot.
    pub fn new(device: &Device) -> Result<Self> {
        let inner = backend::LinkSession::new(device.backend(), device.search_paths())?;
        Ok(Self {
            state: Rc::new(State {
                device: device.clone(),
                inner,
                modules: RefCell::default(),
                taken: RefCell::default(),
                linked: RefCell::default(),
            }),
            thread_bound: PhantomData,
        })
    }

    /// Loads the Slang module in a file, under the name of the file without
    /// its extension.
    ///
    /// For an `import` in the file, Slang takes the module of the session with
    /// the imported name. When there is none, it searches for a file in the
    /// directory of the file and then in
    /// [`DeviceOptions::search_paths`](crate::DeviceOptions::search_paths).
    ///
    /// A load of a file that another module of the session imported already
    /// returns that module, so that a link can list it. A second load with
    /// the same text returns the same module. The session refuses another text
    /// under the same name, because the modules that imported the earlier one
    /// keep using it. To use a file that changed, load it with
    /// [`LinkSession::load_as`] under a new name or start a new session. For a
    /// changed file that this one imports or includes, only a new session
    /// reads the new text.
    ///
    /// After a load that failed because Slang found no file for an `import`, a
    /// second load of the same text can succeed without diagnostics, although
    /// the imported module is still missing. Start a new session after such a
    /// failure.
    ///
    /// The source is trusted input, as the documentation of [`LinkSession`]
    /// describes.
    ///
    /// # Examples
    ///
    /// This example loads the shaders of a program and a file of a user, and
    /// prints the warnings of Slang for the latter. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, LinkSession};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let session = LinkSession::new(&device)?;
    /// let tracer = session.load("/tmp/shaders/tracer.slang")?;
    /// let stripes = session.load("/tmp/user/stripes.slang")?;
    /// eprint!("{}", stripes.diagnostics());
    /// # drop(tracer);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::Io`] when the file cannot be read or is not UTF-8 text.
    /// - [`ErrorKind::InvalidArgument`] when the path is not valid UTF-8, or
    ///   when the session holds a module of the same name with another text,
    ///   which the program loaded or another module imported.
    /// - [`ErrorKind::Compile`] when Slang refuses the source. The error names
    ///   the module, and [`Error::diagnostics`] returns the messages of Slang,
    ///   which name the file and the line. The corrected file can be loaded
    ///   under the same name, and the messages of that load name it with a
    ///   number, such as `stripes (2).slang`. When the failure came from an
    ///   `import`, load the files in a new session. In the old one, Slang can
    ///   refuse the corrected text as another text of the module, which has the
    ///   kind [`ErrorKind::InvalidArgument`].
    pub fn load(&self, path: impl AsRef<Path>) -> Result<LinkModule> {
        let path = path.as_ref();
        let file = SourceFile::read(path, &[])?;
        let source = file.source();
        let key = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let imported = self.imported_name(&key)?;
        let name = imported.as_deref().unwrap_or(source.name);
        if self.state.taken.borrow().contains(&key) {
            return self.load_text(name, &self.new_path(path), source.text);
        }
        let loaded = self.load_text(name, source.path, source.text);
        if loaded.is_err() {
            self.state.taken.borrow_mut().insert(key);
        }
        loaded
    }

    /// Loads the Slang module in a file under the name `name`.
    ///
    /// It works as [`LinkSession::load`] does. Use it for a file that changed
    /// since the session loaded it, or for two files of one name in different
    /// directories. The messages of Slang name the file with a number, such as
    /// `stripes (2).slang`, because Slang reads each path once.
    ///
    /// Only the text of the file itself is read again. A file that it imports
    /// or includes keeps the text that the session read first, without a
    /// message, so a change to such a file needs a new session.
    ///
    /// After a load that failed on an `import`, a second load of the same text
    /// can succeed without diagnostics, so start a new session, as
    /// [`LinkSession::load`] describes. The source is trusted input, as the
    /// documentation of [`LinkSession`] describes.
    ///
    /// # Examples
    ///
    /// This example loads a file again after its user changed it. It needs a
    /// GPU driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, LinkSession};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let session = LinkSession::new(&device)?;
    /// let first = session.load("/tmp/user/stripes.slang")?;
    /// let second = session.load_as("stripes_2", "/tmp/user/stripes.slang")?;
    /// assert_eq!(second.name(), "stripes_2");
    /// # drop(first);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`LinkSession::load`] returns,
    /// and one of kind [`ErrorKind::InvalidArgument`] when the name contains a
    /// NUL byte.
    pub fn load_as(&self, name: &str, path: impl AsRef<Path>) -> Result<LinkModule> {
        let path = path.as_ref();
        let file = SourceFile::read(path, &[])?;
        let source = file.source();
        self.load_text(name, &self.new_path(path), source.text)
    }

    /// Loads a Slang module from source text under the name `name`.
    ///
    /// It works as [`LinkSession::load`] does, and a module that is loaded
    /// later can import this one by its name. For an `import` of the source,
    /// Slang takes the module of the session with the imported name. When there
    /// is none, it searches for a file in the working directory of the process,
    /// because the source has no directory, and then in
    /// [`DeviceOptions::search_paths`](crate::DeviceOptions::search_paths).
    ///
    /// A stray file in the working directory can therefore replace a module
    /// that the session does not hold. To avoid that, load the imported module
    /// first, or give [`LinkSession::load`] the absolute path of a file.
    ///
    /// After a load that failed on an `import`, a second load of the same text
    /// can succeed without diagnostics, so start a new session, as
    /// [`LinkSession::load`] describes. The source is trusted input, as the
    /// documentation of [`LinkSession`] describes.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkSession`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`LinkSession::load`] returns,
    /// except that no file is read, and one of kind
    /// [`ErrorKind::InvalidArgument`] when the name contains a NUL byte.
    pub fn load_from_source(&self, name: &str, source: &str) -> Result<LinkModule> {
        self.load_text_beside(name, &format!("{name}.slang"), source)
    }

    /// Loads `text` as the module `name` at `path`, or at a new path in its
    /// directory when a file has `path`, whose text Slang could take instead,
    /// or when a module of another name has it.
    pub(crate) fn load_text_beside(
        &self,
        name: &str,
        path: &str,
        text: &str,
    ) -> Result<LinkModule> {
        let is_taken = self
            .state
            .modules
            .borrow()
            .values()
            .any(|loaded| loaded.path == path && loaded.name != name);
        if is_taken || Path::new(path).exists() {
            return self.load_text(name, &self.new_path(Path::new(path)), text);
        }
        self.load_text(name, path, text)
    }

    /// Links modules of this session, and prepares each of their compute
    /// entry points as a [`Kernel`](crate::Kernel) of the device.
    ///
    /// The result is an ordinary [`Module`], whose kernels, render pipelines,
    /// and ray tracing pipelines work as those of [`Device::load_module`] do.
    /// It holds the entry points of every listed module, and the specialized
    /// ones follow the others.
    ///
    /// The listed modules reach each other in three ways:
    ///
    /// - A type or a constant that one module declares as `extern` and another
    ///   defines as `export` needs no option. List the module that exports it.
    ///   When two listed modules export one symbol, the later one in the list
    ///   wins, and Slang gives no message.
    /// - A generic entry point runs with the types of a [`Specialization`].
    /// - A value that the shader creates with `createDynamicObject` has one of
    ///   the types of a [`TypeConformance`].
    ///
    /// A module that a listed one imports takes part without being listed,
    /// but the result lacks its entry points. List every module that declares
    /// a type of the options. Without it, Slang can fail, or abort the
    /// program, for a type of an imported module.
    ///
    /// A program sets a parameter by its name, so give the global parameters of
    /// the listed modules different names, or declare a shared one in one
    /// module that the others import. Of two global parameters with one name,
    /// only one could be set, so an entry point that uses one of them cannot be
    /// used, and the call that looks it up returns an error. For this, an entry
    /// point uses either all global `uniform` values or none.
    ///
    /// The options name a type as Slang source outside its namespace does,
    /// such as `Stripes` or `user::Stripes`. Each listed module is searched on
    /// its own, together with what it imports. A type made of types of two
    /// modules, such as `Coat<Wood>`, is found only when one listed module
    /// knows both, so list a module that imports the two.
    ///
    /// The names of types are trusted input. Slang does not refuse every text
    /// that names no valid type, and some can end the process.
    ///
    /// The session keeps the result. A second link of the same modules in the
    /// same order with equal options returns the same module.
    ///
    /// [`Module::function`] fails for a linked module.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkSession`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Device::load_module`] returns,
    /// except that no file is read, and in these cases:
    ///
    /// - [`ErrorKind::InvalidArgument`] when `modules` is empty, or holds a
    ///   module of another session or one module twice.
    /// - [`ErrorKind::InvalidArgument`] when two entry points of one stage that
    ///   a load records have one name, or a name of the options contains a NUL
    ///   byte.
    /// - [`ErrorKind::InvalidArgument`] when a specialization has an empty
    ///   name, or names an entry point that is not generic or has a generic
    ///   parameter that is a value.
    /// - [`ErrorKind::InvalidArgument`] when the number of type arguments of a
    ///   specialization is wrong, or the number of global type arguments,
    ///   also when the options give none and the modules need some.
    /// - [`ErrorKind::InvalidArgument`] when the name of a type stands for two
    ///   types, or a type conformance names an interface that is none, or two
    ///   type conformances of one interface have the same identifier.
    /// - [`ErrorKind::NotFound`] when the modules have no type or no entry
    ///   point of a name that the options give.
    /// - [`ErrorKind::Compile`] when a type does not implement the interface
    ///   that it needs, or when no listed module exports an `extern` symbol
    ///   that a kernel uses. When only a vertex, fragment, or ray tracing entry
    ///   point uses that symbol, the link succeeds, and the creation of a
    ///   pipeline with the entry point fails.
    ///
    /// # Platform support
    ///
    /// - On Direct3D 12 with the feature `rhi`, a draw with a linked module
    ///   needs a buffer for every vertex attribute that the vertex entry point
    ///   declares, also for one that it does not use.
    /// - On a device of the type `DeviceType::Cpu` or `DeviceType::Cuda`, each
    ///   entry point counts as using every parameter. When two global
    ///   parameters of a link have one name there, none of its entry points
    ///   can be used.
    pub fn link(&self, modules: &[&LinkModule], options: &LinkOptions) -> Result<Module> {
        self.check_modules(modules)?;
        options.check()?;
        let names: Vec<&str> = modules.iter().map(|module| module.name()).collect();
        let key = LinkKey {
            modules: names.iter().map(|name| (*name).to_owned()).collect(),
            options: options.clone(),
        };
        if let Some(module) = self.state.linked.borrow().get(&key) {
            return Ok(module.clone());
        }
        let module = self
            .create(modules, options)
            .map_err(|error| error.in_module(&names.join("`, `")))?;
        self.state.linked.borrow_mut().insert(key, module.clone());
        Ok(module)
    }

    /// Returns the device of the session.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.state.device
    }

    /// Links the checked `modules` with the checked `options`.
    fn create(&self, modules: &[&LinkModule], options: &LinkOptions) -> Result<Module> {
        let State { device, inner, .. } = &*self.state;
        let parts: Vec<Part<'_>> = modules
            .iter()
            .map(|module| Part {
                name: &module.loaded.name,
                module: &module.loaded.module,
            })
            .collect();
        let messages = Messages::default();
        let composition = Composition::of_parts(
            inner.session(),
            &parts,
            options,
            backend::Module::records_ray_tracing(device.backend()),
            &messages,
        )?;
        let repeated = composition.repeated_globals(&parts)?;
        let mut loaded =
            backend::Module::link(device.backend(), inner, composition, &repeated, messages)?;
        loaded.refuse_ambiguous(&repeated);
        Ok(device.module(loaded))
    }

    /// Checks that `modules` is not empty and holds each module once, and
    /// only modules of this session.
    fn check_modules(&self, modules: &[&LinkModule]) -> Result<()> {
        if modules.is_empty() {
            return Err(invalid("the link lists no module".to_owned()));
        }
        let own = self.state.modules.borrow();
        for (position, module) in modules.iter().enumerate() {
            let name = module.name();
            let is_own = own
                .get(name)
                .is_some_and(|loaded| Rc::ptr_eq(loaded, &module.loaded));
            if !is_own {
                return Err(invalid(format!(
                    "the module `{name}` belongs to another session, so load it in this one"
                )));
            }
            if modules
                .iter()
                .take(position)
                .any(|earlier| Rc::ptr_eq(&earlier.loaded, &module.loaded))
            {
                return Err(invalid(format!("the link lists the module `{name}` twice")));
            }
        }
        Ok(())
    }

    /// Returns the name of the module of the session that Slang loaded from
    /// the file at the canonical path `file` for an `import`, or `None` when no module came from
    /// that file. The name differs from the file stem when an `import` of
    /// `my_shapes` found the file `my-shapes.slang`.
    fn imported_name(&self, file: &Path) -> Result<Option<String>> {
        let session = self.state.inner.session();
        for loaded in session.loaded_modules().map_err(Error::compile)? {
            let Some(loaded_path) = loaded.file_path().map_err(Error::compile)? else {
                continue;
            };
            if Path::new(loaded_path)
                .canonicalize()
                .is_ok_and(|loaded_path| loaded_path == file)
            {
                let name = loaded.name().map_err(Error::compile)?;
                return Ok(name.map(str::to_owned));
            }
        }
        Ok(None)
    }

    /// Returns a path that no file has and that the session gave to no other
    /// load, in the directory of `path`, with a number in its file name.
    ///
    /// Slang keeps the first text that it reads for the path of a file, and
    /// compiles that text again when it gets another one for the path.
    fn new_path(&self, path: &Path) -> String {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let extension = path.extension().map_or_else(String::new, |extension| {
            format!(".{}", extension.to_string_lossy())
        });
        let mut taken = self.state.taken.borrow_mut();
        let mut number = 2_u32;
        loop {
            let candidate = path.with_file_name(format!("{stem} ({number}){extension}"));
            if !candidate.exists() && taken.insert(candidate.clone()) {
                return candidate.to_string_lossy().into_owned();
            }
            number += 1;
        }
    }

    /// Compiles `text` as the module `name` at `path`, or returns the module
    /// of an earlier load of the same name and text.
    fn load_text(&self, name: &str, path: &str, text: &str) -> Result<LinkModule> {
        if name.contains('\0') {
            return Err(Error::new(ErrorKind::InvalidArgument, LOAD)
                .with_detail(format!("the module name {name:?} contains a NUL byte")));
        }
        let mut modules = self.state.modules.borrow_mut();
        if let Some(loaded) = modules.get(name) {
            if loaded.text != text {
                return Err(other_text(name));
            }
            return Ok(LinkModule {
                loaded: loaded.clone(),
                thread_bound: PhantomData,
            });
        }
        let session = self.state.inner.session();
        let compiled = session
            .load_module_from_source(name, path, text)
            .map_err(|error| {
                if holds_another_text(error.diagnostics()) {
                    other_text(name)
                } else {
                    Error::compile(error).in_module(name)
                }
            })?;
        let loaded = Rc::new(LoadedModule {
            name: name.to_owned(),
            path: path.to_owned(),
            text: text.to_owned(),
            module: compiled.value,
            diagnostics: compiled.diagnostics,
        });
        modules.insert(name.to_owned(), loaded.clone());
        Ok(LinkModule {
            loaded,
            thread_bound: PhantomData,
        })
    }
}

impl fmt::Debug for LinkSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let modules = self.state.modules.borrow();
        let mut names: Vec<&str> = modules.keys().map(String::as_str).collect();
        names.sort_unstable();
        f.debug_struct("LinkSession")
            .field("modules", &names)
            .finish_non_exhaustive()
    }
}

/// A Slang module that a [`LinkSession`] loaded, ready for
/// [`LinkSession::link`].
///
/// Unlike a [`Module`], it has no kernels, because it may lack the types that
/// another module gives it.
///
/// Cloning a module is cheap and returns another handle to the same module.
///
/// A module is neither [`Send`] nor [`Sync`]: it stays on the thread of its
/// session. This program does not compile, because a module is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::LinkModule>();
/// ```
///
/// This program does not compile either, because a module is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::LinkModule>();
/// ```
///
/// # Examples
///
/// See the example of [`LinkSession`].
#[derive(Clone)]
pub struct LinkModule {
    loaded: Rc<LoadedModule>,
    thread_bound: PhantomData<*const ()>,
}

impl LinkModule {
    /// Returns the name of the module, by which another module of its session
    /// imports it.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkSession::load_as`].
    #[must_use]
    pub fn name(&self) -> &str {
        &self.loaded.name
    }

    /// Returns the messages that Slang gave for the load, such as its
    /// warnings, or empty diagnostics when it gave none.
    ///
    /// The messages of a link are in [`Module::diagnostics`] of its result.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkSession::load`].
    #[must_use]
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.loaded.diagnostics
    }
}

impl fmt::Debug for LinkModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkModule")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

/// What [`LinkSession::link`] gives the modules that it links: the types of
/// generic code, the types that a shader can choose at run time, and the
/// entry points to compile.
///
/// The default options give no types and compile every entry point.
///
/// # Examples
///
/// This example makes two kernels from one generic entry point, adds the two
/// types between which the kernel `evalDynamic` chooses at run time, and
/// leaves out every other entry point of the modules:
///
/// ```
/// use slango::{LinkOptions, Specialization, TypeConformance};
///
/// let options = LinkOptions::new()
///     .with_type_conformance(TypeConformance::new("Checker", "ITexture").with_id(0))
///     .with_type_conformance(TypeConformance::new("Stripes", "ITexture").with_id(1))
///     .with_specialization(Specialization::new("eval", ["Checker"]).with_name("evalChecker"))
///     .with_specialization(Specialization::new("eval", ["Stripes"]).with_name("evalStripes"))
///     .with_entry_points(["evalChecker", "evalStripes", "evalDynamic"]);
/// # drop(options);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LinkOptions {
    type_conformances: Vec<TypeConformance>,
    specializations: Vec<Specialization>,
    global_arguments: Vec<String>,
    entry_points: Option<Vec<String>>,
}

impl LinkOptions {
    /// Returns the default options.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a type that the shader can choose at run time through an
    /// interface.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn with_type_conformance(mut self, conformance: TypeConformance) -> Self {
        self.type_conformances.push(conformance);
        self
    }

    /// Adds an entry point that is a generic one with its types filled in.
    ///
    /// Each specialization adds one entry point, so one generic closest-hit
    /// shader can serve many hit groups of a ray tracing pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn with_specialization(mut self, specialization: Specialization) -> Self {
        self.specializations.push(specialization);
        self
    }

    /// Sets the types of the global `type_param` parameters of the modules,
    /// in the order of the listed modules and of their declarations.
    ///
    /// Each such parameter needs a type, also when no entry point uses it.
    /// Those of a module that is imported but not listed get none, so list the
    /// module. The names of types are trusted input, as
    /// [`LinkSession::link`] describes.
    ///
    /// # Examples
    ///
    /// This example gives a shader with the global declaration
    /// `type_param TColour : IColour;` the type `Rgb`:
    ///
    /// ```
    /// use slango::LinkOptions;
    ///
    /// let options = LinkOptions::new().with_global_arguments(["Rgb"]);
    /// # drop(options);
    /// ```
    #[must_use]
    pub fn with_global_arguments(
        mut self,
        types: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.global_arguments = types.into_iter().map(Into::into).collect();
        self
    }

    /// Compiles only the entry points with the given names, those of the
    /// specializations under their new names.
    ///
    /// A name that entry points of two stages share selects both. Without
    /// this option, a link compiles every entry point of its modules, and each
    /// takes time.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn with_entry_points(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.entry_points = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// Checks what the options show without the modules: that no name holds a
    /// NUL byte, which Slang cannot take, and that no specialization has an
    /// empty name.
    fn check(&self) -> Result<()> {
        if let Some(name) = self.names().find(|name| name.contains('\0')) {
            return Err(invalid(format!("the name {name:?} contains a NUL byte")));
        }
        if let Some(unnamed) = self
            .specializations
            .iter()
            .find(|specialization| specialization.name.as_deref() == Some(""))
        {
            return Err(invalid(format!(
                "the name of a specialization of the entry point `{}` is empty",
                unnamed.entry_point
            )));
        }
        Ok(())
    }

    /// Returns every name of the options.
    fn names(&self) -> impl Iterator<Item = &str> {
        let conformances = self
            .type_conformances
            .iter()
            .flat_map(|conformance| [&conformance.ty, &conformance.interface]);
        let specializations = self.specializations.iter().flat_map(|specialization| {
            [&specialization.entry_point]
                .into_iter()
                .chain(&specialization.arguments)
                .chain(&specialization.name)
        });
        conformances
            .chain(specializations)
            .chain(&self.global_arguments)
            .chain(self.entry_points.iter().flatten())
            .map(String::as_str)
    }
}

/// A type that a shader can choose at run time for a value of an interface.
///
/// A shader creates such a value with Slang's
/// `createDynamicObject<IMaterial>(id, data)`, where `id` is the identifier
/// of a type. The compiled code has one branch for each type conformance of
/// the interface.
///
/// # Examples
///
/// See the example of [`LinkOptions`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypeConformance {
    ty: String,
    interface: String,
    id: Option<u32>,
}

impl TypeConformance {
    /// States that the Slang type named `ty` implements the interface named
    /// `interface`, with an identifier that Slang chooses. The names of types
    /// are trusted input, as [`LinkSession::link`] describes.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn new(ty: impl Into<String>, interface: impl Into<String>) -> Self {
        Self {
            ty: ty.into(),
            interface: interface.into(),
            id: None,
        }
    }

    /// Sets the identifier of the type, which the shader passes to
    /// `createDynamicObject`.
    ///
    /// The types of one interface need different identifiers. No check sees
    /// the identifier that a shader computes, so for one that no type has, the
    /// shader runs the code of one of the types without an error.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn with_id(mut self, id: u32) -> Self {
        self.id = Some(id);
        self
    }
}

/// An entry point that a link makes from a generic one by giving it its
/// types.
///
/// # Examples
///
/// See the example of [`LinkOptions`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Specialization {
    entry_point: String,
    arguments: Vec<String>,
    name: Option<String>,
}

impl Specialization {
    /// Gives the generic entry point named `entry_point` the Slang types
    /// named `types`, one for each of its type parameters, in their order.
    ///
    /// The result has the name of the generic entry point. Only types can be
    /// given. For a number that a user chooses, declare a constant as
    /// `extern static const` in the shader, which another module exports. The
    /// names of types are trusted input, as [`LinkSession::link`] describes.
    ///
    /// When entry points of several stages have the name `entry_point`, the
    /// generic one is meant. Two generic ones of one name cannot be
    /// specialized.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn new(
        entry_point: impl Into<String>,
        types: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            entry_point: entry_point.into(),
            arguments: types.into_iter().map(Into::into).collect(),
            name: None,
        }
    }

    /// Sets the name of the result, by which [`Module::kernel`] or a pipeline
    /// finds it.
    ///
    /// Two specializations of one entry point need two names, and a link
    /// refuses an empty one.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkOptions`].
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Returns the name of the result.
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.entry_point)
    }
}

/// Returns whether `diagnostics` hold the error E38202, with which Slang
/// refuses a text because its session holds a module of the same name with
/// another one.
fn holds_another_text(diagnostics: &Diagnostics) -> bool {
    diagnostics
        .as_str()
        .lines()
        .any(|line| line.starts_with("error[E38202]"))
}

/// Returns the error of a load whose name a module of the session with
/// another text has.
fn other_text(name: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, LOAD).with_detail(format!(
        "the session holds a module named `{name}` with another text, which other modules may have imported or whose load may have failed, so load this one under another name, such as with `LinkSession::load_as`, or in a new session"
    ))
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, LINK).with_detail(detail)
}

fn not_found(detail: String) -> Error {
    Error::new(ErrorKind::NotFound, LINK).with_detail(detail)
}

/// Returns `names` in backquotes, separated by commas.
fn quoted<S: AsRef<str>>(names: &[S]) -> String {
    let names: Vec<String> = names
        .iter()
        .map(|name| format!("`{}`", name.as_ref()))
        .collect();
    names.join(", ")
}

/// Returns the error of a function of a linked module.
pub(crate) fn no_functions() -> Error {
    Error::new(ErrorKind::Unsupported, function::FIND).with_detail(
        "the module is the result of a link, whose functions slango does not call, so load the module of the function with `Device::load_module`".to_owned(),
    )
}

#[cfg(test)]
mod tests;

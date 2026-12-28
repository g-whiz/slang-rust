use std::cell::OnceCell;
use std::fmt;
use std::marker::PhantomData;
use std::ops::RangeInclusive;
use std::rc::Rc;

use slang_compiler::reflection::{
    self, Decl, DeclKind, LayoutSize, ModifierId, ProgramLayout, ScalarType, Type, TypeKind,
    Variable,
};
use slang_compiler::{LinkedProgram, TargetIndex};

use crate::Device;
use crate::call::Subject;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{self, Messages, Scalar, UsageSource, WalkedKernel};
use crate::module::Module;

mod cache;
mod call;
mod generate;
mod shape;

pub(crate) use cache::Cache;
pub use call::FunctionCall;
pub(crate) use generate::Key;
pub(crate) use shape::Grid;

pub(crate) const FIND: &str = "find a function";
const READ_GENERATED: &str = "read a generated kernel";

/// A plain function of a loaded [`Module`], one that is no entry point, with
/// the types of its parameters and of its result.
///
/// Get one from [`Module::function`], which checks that the function has
/// only parameters and a result of types that this crate can carry, and run
/// it with [`Function::call`].
///
/// Cloning a function is cheap and returns another handle to the same
/// function. A function keeps its module alive.
///
/// A function is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// loaded its module, as the [`Module`] itself does. This program does not
/// compile, because a function is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Function>();
/// ```
///
/// This program does not compile either, because a function is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Function>();
/// ```
///
/// # Examples
///
/// See the example of [`Module::function`].
#[derive(Clone)]
pub struct Function {
    module: Module,
    signature: Rc<Signature>,
    thread_bound: PhantomData<*const ()>,
}

impl Function {
    /// Returns the name of the function as the lookup gave it, such as
    /// `Noise::value`.
    ///
    /// # Examples
    ///
    /// See the example of [`Module::function`].
    #[must_use]
    pub fn name(&self) -> &str {
        &self.signature.name
    }

    /// Returns the device of the module of the function.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.module.device
    }
}

impl fmt::Debug for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Function")
            .field("signature", &self.signature)
            .finish_non_exhaustive()
    }
}

impl Module {
    /// Returns the plain function with the given name, a function of the
    /// Slang source that is no entry point.
    ///
    /// The name is the one that Slang source outside the function's
    /// namespace or type writes, such as `energy`, `noise::value` for a
    /// function in a namespace, or `Noise::value` for a `static` method. It
    /// names a function of the module itself, which is its file and the
    /// files that it includes with `__include`. A function of the same name
    /// in an imported module or in the core module of Slang, such as `lerp`,
    /// does not count.
    ///
    /// Each parameter has one of these types, and the function returns one
    /// of them other than `bool`, or `void`:
    ///
    /// - `float`, `int`, `uint`, or, for an `in` parameter only, `bool`.
    /// - A vector of 1 to 4 components of `float`, `int`, or `uint`, or a
    ///   matrix of them with 2 to 4 rows and 2 to 4 columns.
    /// - An array of fixed length of these types other than `bool`, or of
    ///   such arrays. A kernel for a function with a large array, such as one
    ///   of 512 elements, takes seconds to compile.
    ///
    /// A function that the lookup refuses can be reached through a wrapper
    /// function in the module that has one signature of these types.
    ///
    /// The lookup reads what Slang reports about a function, so it does not
    /// see these facts:
    ///
    /// - The access of the function. In a file with a `module` declaration or
    ///   an access modifier, other Slang modules reach only a `public`
    ///   function, but the lookup also accepts one that is not. A kernel that
    ///   calls it fails to compile.
    /// - Whether an imported module declares a function with the same name
    ///   and signature, which can make a call of the function ambiguous, so
    ///   that a kernel that calls it fails to compile.
    /// - The marks `__ref` and `__constref` of a parameter, which the crate
    ///   takes for an `in` parameter, so what the function writes to it is
    ///   lost.
    /// - The default value of a parameter, so every parameter needs a value.
    ///
    /// # Examples
    ///
    /// This example looks up a function in a module that has no entry point.
    /// It needs a GPU driver or a software driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "energy",
    ///     "float energy(float3 v, float weight) { return weight * dot(v, v); }",
    /// )?;
    /// let energy = module.function("energy")?;
    /// assert_eq!(energy.name(), "energy");
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::NotFound`] when the module itself declares no function
    ///   of the name.
    /// - [`ErrorKind::InvalidArgument`] when the name is not one or more
    ///   identifiers joined by `::`, when the module declares the function
    ///   more than once, for which a declaration without a body counts as
    ///   well, or when the function is generic, an entry point, or a method
    ///   without `static`. It is also the kind when the name of the module
    ///   holds a double quote or a line break or ends in a backslash, with
    ///   which no other Slang module can import it.
    /// - [`ErrorKind::UnsupportedParameter`] when a parameter or the result
    ///   has another type than those above, such as a structure, a texture,
    ///   or a buffer, when an `out` or `inout` parameter is a `bool`, or when
    ///   a parameter has the name of a global parameter, from which a call
    ///   could not tell it apart.
    /// - [`ErrorKind::Compile`] when Slang cannot compile the module again,
    ///   or cannot link it.
    /// - [`ErrorKind::Unsupported`], with the feature `wgpu` only, for a
    ///   module that the macro `shader!` of the crate `slango-macros`
    ///   compiled, which holds no Slang source.
    ///
    /// # Platform support
    ///
    /// With the feature `wgpu`, the first lookup compiles the module again,
    /// from the source text that the load read, and the module then keeps the
    /// Slang session alive. Slang reads the imported and included files again
    /// at that time. When one of them changed since the load, the functions
    /// are those of its new text, or the lookup fails with
    /// [`ErrorKind::Compile`]. A module that `shader!` compiled has no
    /// functions there.
    ///
    /// With the feature `rhi`, a lookup uses the module of the load and reads
    /// no file, also for a module that `shader!` compiled.
    pub fn function(&self, name: &str) -> Result<Function> {
        let signature = self.inner.functions()?.signature(name)?;
        Ok(Function {
            module: self.clone(),
            signature: Rc::new(signature),
            thread_bound: PhantomData,
        })
    }
}

/// A compiled module whose functions a lookup reads, with the name that it
/// was loaded under, by which another module of its session imports it, and
/// the program that the first lookup links from it.
#[derive(Clone, Copy)]
pub(crate) struct FunctionModule<'a> {
    pub(crate) name: &'a str,
    pub(crate) module: &'a slang_compiler::Module,
    pub(crate) linked: &'a OnceCell<LinkedProgram>,
}

/// Returns the value of `cell`, which the first call that succeeds makes. A
/// call that fails leaves the cell empty.
pub(crate) fn get_or_try_init<T>(
    cell: &OnceCell<T>,
    make: impl FnOnce() -> Result<T>,
) -> Result<&T> {
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let value = make()?;
    Ok(cell.get_or_init(|| value))
}

/// Which function a generated kernel runs for each element of a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Mode {
    /// The function itself.
    Primal,
    /// Its backward derivative.
    Backward,
}

/// The name of a function with the types of its parameters, in their order,
/// and of its result, or `None` for `void`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signature {
    name: String,
    /// Whether Slang can generate a derivative of the function.
    differentiable: bool,
    parameters: Vec<Parameter>,
    result: Option<ValueType>,
    /// The names of the global parameters of the module and of the modules
    /// that it imports.
    globals: Vec<String>,
    /// The path of the first pointer among those global parameters, which
    /// every generated kernel of the function declares.
    global_pointer: Option<String>,
}

impl Signature {
    fn has_parameter(&self, name: &str) -> bool {
        self.parameters
            .iter()
            .any(|parameter| parameter.name == name)
    }

    /// Whether the parameter path `path` starts at a global parameter.
    fn has_global(&self, path: &str) -> bool {
        let name = path.split('.').next();
        self.globals
            .iter()
            .any(|global| Some(global.as_str()) == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Parameter {
    name: String,
    direction: Direction,
    /// Whether the parameter is marked `no_diff`, which leaves it out of a
    /// derivative. Slang also marks each parameter of a differentiable
    /// function whose type has no derivative.
    no_diff: bool,
    ty: ValueType,
}

impl Parameter {
    /// Whether a derivative of the function has one with respect to the
    /// parameter.
    fn is_differentiable(&self) -> bool {
        !self.no_diff && self.ty.is_differentiable()
    }
}

/// Which way the value of a parameter goes in a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    In,
    Out,
    InOut,
}

/// The type of a parameter or of a result, without the strides of a layout,
/// which depend on where a kernel stores the value.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ValueType {
    Scalar(Scalar),
    Vector {
        scalar: Scalar,
        length: usize,
    },
    Matrix {
        scalar: Scalar,
        rows: usize,
        columns: usize,
    },
    Array {
        length: usize,
        element: Box<ValueType>,
    },
}

impl ValueType {
    /// Whether the values of the type have a derivative, which are those that
    /// consist of `float`.
    fn is_differentiable(&self) -> bool {
        match self {
            Self::Scalar(scalar) | Self::Vector { scalar, .. } | Self::Matrix { scalar, .. } => {
                *scalar == Scalar::Float32
            }
            Self::Array { element, .. } => element.is_differentiable(),
        }
    }
}

fn not_found(detail: String) -> Error {
    Error::new(ErrorKind::NotFound, FIND).with_detail(detail)
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, FIND).with_detail(detail)
}

fn unsupported(detail: String) -> Error {
    Error::new(ErrorKind::UnsupportedParameter, FIND).with_detail(detail)
}

/// The program that links a generated module to the module whose function it
/// calls, with the target to generate its code for.
pub(crate) struct Generated {
    pub(crate) program: LinkedProgram,
    pub(crate) target: TargetIndex,
}

impl Generated {
    /// Compiles `text` as the module `name` in the session of `module`, whose
    /// function the text calls, and links both with the one kernel of the
    /// text.
    pub(crate) fn new(module: &slang_compiler::Module, name: &str, text: &str) -> Result<Self> {
        let session = module.session();
        let generated = session
            .load_module_from_source(name, format!("{name}.slang"), text)
            .map_err(Error::compile)?
            .into_value();
        let entry_point = generated
            .entry_point(generate::ENTRY_POINT)
            .map_err(Error::compile)?;
        let program = layout::link_program(
            session,
            &[module, &generated],
            [&entry_point],
            &Messages::default(),
        )?;
        let target = session.target_index(0).map_err(Error::compile)?;
        Ok(Self { program, target })
    }

    /// Returns the walk of the generated kernel, the usage of whose bindings
    /// comes from `usage`, or the error of a kernel that no call can give its
    /// arguments. A message names the kernel as `subject`, the function that it
    /// calls.
    pub(crate) fn walk(&self, usage: UsageSource, subject: Subject<'_>) -> Result<WalkedKernel> {
        let subject = subject.to_string();
        let walked = layout::walk_generated(&self.program, self.target, usage, &subject)?;
        let walked = walked.ok_or_else(|| {
            Error::new(ErrorKind::Compile, READ_GENERATED).with_detail(
                "Slang reports no compute entry point for the generated module".to_owned(),
            )
        })?;
        if let Some(path) = layout::used_acceleration_structure(&walked.0.bindings) {
            return Err(
                Error::new(ErrorKind::Unsupported, READ_GENERATED).with_detail(format!(
                    "the kernel uses the acceleration structure `{path}`, which a call of a function cannot bind"
                )),
            );
        }
        Ok(walked)
    }
}

impl FunctionModule<'_> {
    /// Returns the layout of the program linked from the module, which holds
    /// the global parameters of the module and of those that it imports.
    fn layout(&self) -> Result<ProgramLayout<'_>> {
        let program = get_or_try_init(self.linked, || {
            Ok(self.module.link().map_err(Error::compile)?.into_value())
        })?;
        let target = self
            .module
            .session()
            .target_index(0)
            .map_err(Error::compile)?;
        Ok(program.layout(target).map_err(Error::compile)?.into_value())
    }

    /// Finds the one function named `name` that the module itself declares
    /// and returns its signature, or the error of a function that no call
    /// could serve.
    pub(crate) fn signature(&self, name: &str) -> Result<Signature> {
        check_module_name(self.name)?;
        check_name(name)?;
        let layout = self.layout()?;
        let function = self.find(layout, name)?;
        self.check_callable(function, name)?;
        let signature = read_signature(function, name, &global_names(layout)?)?;
        Ok(Signature {
            global_pointer: layout::global_pointer(layout),
            ..signature
        })
    }

    /// Returns the only function named `name` whose outermost declaration is
    /// that of the module.
    fn find<'p>(&self, layout: ProgramLayout<'p>, name: &str) -> Result<reflection::Function<'p>> {
        let own = self.module.decl();
        let found = layout.find_function_by_name(name).map_err(Error::compile)?;
        let candidates: Vec<reflection::Function<'_>> = match found {
            Some(function) if function.is_overloaded() => function.overloads().collect(),
            Some(function) => vec![function],
            None => Vec::new(),
        };
        let mut declared = candidates.into_iter().filter(|candidate| {
            let outermost = std::iter::successors(candidate.decl(), |decl| decl.parent()).last();
            outermost.is_some() && outermost == own
        });
        let Some(function) = declared.next() else {
            return Err(not_found(format!(
                "the module `{}` itself declares no function named `{name}`",
                self.name
            )));
        };
        let others = declared.count();
        if others > 0 {
            return Err(invalid(format!(
                "the module `{}` declares the function `{name}` {} times, so give a wrapper function a name of its own",
                self.name,
                others + 1
            )));
        }
        Ok(function)
    }

    /// Checks that another module can call `function`, which `name` found,
    /// with values for its parameters alone.
    fn check_callable(&self, function: reflection::Function<'_>, name: &str) -> Result<()> {
        if function.generic_container().is_some() {
            return Err(invalid(format!(
                "the function `{name}` is generic, so call it from a wrapper function that names its types"
            )));
        }
        let decl = function.decl();
        for entry_point in self.module.entry_points().map_err(Error::compile)? {
            let entry_point = entry_point.map_err(Error::compile)?;
            if entry_point.function().and_then(reflection::Function::decl) == decl {
                return Err(invalid(format!(
                    "the function `{name}` is an entry point, which `Module::kernel` returns when it is a kernel"
                )));
            }
        }
        let parent = decl
            .and_then(Decl::parent)
            .map(Decl::kind)
            .transpose()
            .map_err(Error::compile)?;
        if in_type(parent, name) && !function.has_modifier(ModifierId::Static) {
            return Err(invalid(format!(
                "the function `{name}` is a method without `static`, which needs a value of its type, so call it from a wrapper function"
            )));
        }
        Ok(())
    }
}

/// Returns whether the function that `name` found, whose declaration sits in
/// one of the kind `parent`, is a member of a type.
///
/// Slang reports the same kind, [`DeclKind::Unsupported`], for an
/// `extension`, an `interface`, and a file that the module includes. The name
/// tells them apart: a function directly in a file has a name of one
/// identifier, while a member of a type is found only through the name of the
/// type.
fn in_type(parent: Option<DeclKind>, name: &str) -> bool {
    match parent {
        None | Some(DeclKind::Module | DeclKind::Namespace) => false,
        Some(DeclKind::Unsupported) => name.contains("::"),
        Some(_) => true,
    }
}

/// Checks that another Slang module can import a module loaded under `name`,
/// which an import writes between double quotes on one line. A backslash at
/// the end would keep Slang from seeing the closing quote.
fn check_module_name(name: &str) -> Result<()> {
    if name.contains(['"', '\n', '\r']) || name.ends_with('\\') {
        return Err(invalid(format!(
            "the module is named {name:?}, and a kernel that calls its functions cannot import a module whose name holds a double quote or a line break or ends in a backslash, so load it under another name"
        )));
    }
    Ok(())
}

/// Checks that `name` is one or more identifiers joined by `::`. As in Slang,
/// an identifier may hold any character outside ASCII.
fn check_name(name: &str) -> Result<()> {
    let is_identifier = |part: &str| {
        !part.starts_with(|first: char| first.is_ascii_digit())
            && !part.is_empty()
            && part
                .chars()
                .all(|c| c == '_' || c.is_ascii_alphanumeric() || !c.is_ascii())
    };
    if name.split("::").all(is_identifier) {
        return Ok(());
    }
    Err(invalid(format!(
        "`{name}` is not a function name, which is one or more identifiers joined by `::`"
    )))
}

/// Returns the names of the global parameters of a program.
fn global_names(layout: ProgramLayout<'_>) -> Result<Vec<&str>> {
    layout
        .parameter_layouts()
        .filter_map(|parameter| {
            parameter
                .variable()
                .and_then(|variable| variable.name().transpose())
        })
        .collect::<slang_compiler::Result<_>>()
        .map_err(Error::compile)
}

fn read_signature(
    function: reflection::Function<'_>,
    name: &str,
    globals: &[&str],
) -> Result<Signature> {
    let parameters = function
        .parameters()
        .enumerate()
        .map(|(position, parameter)| read_parameter(parameter, position, name, globals))
        .collect::<Result<_>>()?;
    let result = function.return_type().ok_or_else(|| {
        unsupported(format!(
            "Slang reports no result type for the function `{name}`"
        ))
    })?;
    Ok(Signature {
        name: name.to_owned(),
        differentiable: function.has_modifier(ModifierId::Differentiable),
        parameters,
        result: read_result(result, name)?,
        globals: globals.iter().copied().map(str::to_owned).collect(),
        global_pointer: None,
    })
}

fn read_parameter(
    variable: Variable<'_>,
    position: usize,
    function: &str,
    globals: &[&str],
) -> Result<Parameter> {
    let name = variable.name().map_err(Error::compile)?.unwrap_or_default();
    if name.is_empty() {
        return Err(unsupported(format!(
            "the parameter at position {position} of the function `{function}` has no name to set it by"
        )));
    }
    if globals.contains(&name) {
        return Err(unsupported(format!(
            "the parameter `{name}` of the function `{function}` has the name of a global parameter, so rename one of the two"
        )));
    }
    let ty = variable.ty().ok_or_else(|| {
        unsupported(format!(
            "Slang reports no type for the parameter `{name}` of the function `{function}`"
        ))
    })?;
    let Some(value) = value_type(ty)? else {
        return Err(unsupported(format!(
            "the parameter `{name}` of the function `{function}` has the type `{}`, which slango cannot pass to a function",
            ty.full_name().map_err(Error::compile)?
        )));
    };
    let direction = direction_of(variable);
    if value == ValueType::Scalar(Scalar::Bool) && direction != Direction::In {
        return Err(unsupported(format!(
            "the parameter `{name}` of the function `{function}` has the type `bool`, which slango cannot return from a function"
        )));
    }
    Ok(Parameter {
        name: name.to_owned(),
        direction,
        no_diff: variable.has_modifier(ModifierId::NoDiff),
        ty: value,
    })
}

/// Returns the direction of a parameter. Slang reports `inout` as one
/// modifier and `in out`, which means the same, as the two modifiers `in`
/// and `out`.
fn direction_of(parameter: Variable<'_>) -> Direction {
    let has = |modifier| parameter.has_modifier(modifier);
    if has(ModifierId::InOut) || (has(ModifierId::In) && has(ModifierId::Out)) {
        Direction::InOut
    } else if has(ModifierId::Out) {
        Direction::Out
    } else {
        Direction::In
    }
}

/// Returns the type of a result, or `None` for `void`.
fn read_result(ty: Type<'_>, function: &str) -> Result<Option<ValueType>> {
    if ty.scalar_type().map_err(Error::compile)? == ScalarType::Void
        && ty.kind().map_err(Error::compile)? == TypeKind::Scalar
    {
        return Ok(None);
    }
    match value_type(ty)? {
        None | Some(ValueType::Scalar(Scalar::Bool)) => Err(unsupported(format!(
            "the function `{function}` returns the type `{}`, which slango cannot return from a function",
            ty.full_name().map_err(Error::compile)?
        ))),
        value => Ok(value),
    }
}

/// Returns the type of a value that a call can carry, or `None` for any
/// other type. Only a scalar on its own can be a `bool`. Slang reports the
/// length 0 for the array of a parameter such as `float values[]`, which has
/// no fixed length.
fn value_type(ty: Type<'_>) -> Result<Option<ValueType>> {
    let scalar = || -> Result<Option<Scalar>> {
        Ok(Scalar::from_slang(
            ty.scalar_type().map_err(Error::compile)?,
        ))
    };
    let numeric = || Ok(scalar()?.filter(|scalar| *scalar != Scalar::Bool));
    Ok(match ty.kind().map_err(Error::compile)? {
        TypeKind::Scalar => scalar()?.map(ValueType::Scalar),
        TypeKind::Vector => {
            let length = match ty.element_count() {
                LayoutSize::Finite(length) => within(length, 1..=4),
                _ => None,
            };
            numeric()?
                .zip(length)
                .map(|(scalar, length)| ValueType::Vector { scalar, length })
        }
        TypeKind::Matrix => {
            let shape = within(ty.row_count(), 2..=4).zip(within(ty.column_count(), 2..=4));
            numeric()?
                .zip(shape)
                .map(|(scalar, (rows, columns))| ValueType::Matrix {
                    scalar,
                    rows,
                    columns,
                })
        }
        TypeKind::Array => {
            let length = match ty.element_count() {
                LayoutSize::Finite(length) => within(length, 1..=usize::MAX),
                _ => None,
            };
            ty.element_type()
                .map(value_type)
                .transpose()?
                .flatten()
                .filter(|element| *element != ValueType::Scalar(Scalar::Bool))
                .zip(length)
                .map(|(element, length)| ValueType::Array {
                    length,
                    element: Box::new(element),
                })
        }
        _ => None,
    })
}

/// Returns `count` when it lies in `range`.
fn within(count: impl TryInto<usize>, range: RangeInclusive<usize>) -> Option<usize> {
    count.try_into().ok().filter(|count| range.contains(count))
}

#[cfg(test)]
mod tests;

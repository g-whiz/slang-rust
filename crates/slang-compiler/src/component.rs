use std::fmt;
use std::ptr::{self, NonNull};

use slang_compiler_sys::{
    CompilerOptionEntry, IComponentType, IEntryPoint, IMetadata, IModule, ISlangBlob,
    ITypeConformance, ProgramLayout as RawProgramLayout, SlangInt, SlangReflection, SlangResult,
    SpecializationArg as RawSpecializationArg, SpecializationArg_Kind, SpecializationArg_anon0,
};

use crate::blob::{self, Blob, Metadata};
use crate::error::{Compiled, Error, ErrorKind, Operation, Result};
use crate::guard;
use crate::mapping;
use crate::module::{EntryPoint, Module};
use crate::options::{CompilerOptions, PreparedOptions};
use crate::owned::{ComInterface, Owned};
use crate::reflection::{ProgramLayout, Type};
use crate::session::{Session, TargetIndex};
use crate::strings::c_string;

/// The linking calls of a generated interface type that derives from
/// `IComponentType`.
///
/// # Safety
///
/// An implementer guarantees that each function calls the method of the same
/// name of `IComponentType` through the generated thunk of `Self`, which calls
/// through the vtable of the object that `this` points to. Breaking this is
/// undefined behaviour.
pub(crate) unsafe trait ComponentInterface: ComInterface {
    /// Calls `link` on the object.
    ///
    /// # Safety
    ///
    /// `this` points to a live object that implements `Self`, `out` and
    /// `diagnostics` are live out-pointers, and the caller raises the Slang
    /// call guard. Breaking any of them is undefined behaviour.
    unsafe fn link(
        this: *mut Self,
        out: *mut *mut IComponentType,
        diagnostics: *mut *mut ISlangBlob,
    ) -> SlangResult;

    /// Calls `linkWithOptions` on the object.
    ///
    /// # Safety
    ///
    /// As for [`ComponentInterface::link`], and `entries` points to `count`
    /// live option entries whose strings are live C strings, or is null when
    /// `count` is zero. Breaking any of them is undefined behaviour.
    unsafe fn link_with_options(
        this: *mut Self,
        out: *mut *mut IComponentType,
        count: u32,
        entries: *const CompilerOptionEntry,
        diagnostics: *mut *mut ISlangBlob,
    ) -> SlangResult;

    /// Calls `getLayout` on the object.
    ///
    /// # Safety
    ///
    /// `this` points to a live object that implements `Self`, `diagnostics`
    /// is a live out-pointer, and the caller raises the Slang call guard.
    /// Breaking any of them is undefined behaviour.
    unsafe fn get_layout(
        this: *mut Self,
        target: SlangInt,
        diagnostics: *mut *mut ISlangBlob,
    ) -> *mut RawProgramLayout;
}

macro_rules! component_interfaces {
    ($($interface:ident),+ $(,)?) => {$(
        // SAFETY: `$interface` derives from `IComponentType`, and its
        // generated thunks call `link` and `linkWithOptions` through the
        // object's own vtable.
        unsafe impl ComponentInterface for $interface {
            unsafe fn link(
                this: *mut Self,
                out: *mut *mut IComponentType,
                diagnostics: *mut *mut ISlangBlob,
            ) -> SlangResult {
                // SAFETY: the caller guarantees that `this` is live and that
                // both out-pointers are live.
                unsafe {
                    guard::abort_on_exception(concat!(stringify!($interface), "::link"), || {
                        $interface::link(this, out, diagnostics)
                    })
                }
            }

            unsafe fn link_with_options(
                this: *mut Self,
                out: *mut *mut IComponentType,
                count: u32,
                entries: *const CompilerOptionEntry,
                diagnostics: *mut *mut ISlangBlob,
            ) -> SlangResult {
                // SAFETY: the caller guarantees that `this` is live, that both
                // out-pointers are live, and that `entries` holds `count` live
                // entries.
                unsafe {
                    guard::abort_on_exception(
                        concat!(stringify!($interface), "::linkWithOptions"),
                        || $interface::linkWithOptions(this, out, count, entries, diagnostics),
                    )
                }
            }

            unsafe fn get_layout(
                this: *mut Self,
                target: SlangInt,
                diagnostics: *mut *mut ISlangBlob,
            ) -> *mut RawProgramLayout {
                // SAFETY: the caller guarantees that `this` is live and that
                // `diagnostics` is live.
                unsafe {
                    guard::abort_on_exception(concat!(stringify!($interface), "::getLayout"), || {
                        $interface::getLayout(this, target, diagnostics)
                    })
                }
            }
        }
    )+};
}

component_interfaces!(IModule, IEntryPoint, IComponentType, ITypeConformance);

/// Links the component type `raw` of `session`, with `options` for
/// `linkWithOptions` or without options for `link`, for the public method
/// `method`.
pub(crate) fn link<I: ComponentInterface>(
    raw: &Owned<I>,
    session: &Session,
    entry_point_count: usize,
    options: Option<&CompilerOptions>,
    method: &str,
) -> Result<Compiled<LinkedProgram>> {
    let operation = Operation::Link;
    let mut prepared = PreparedOptions::default();
    if let Some(options) = options {
        prepared.append(options, operation)?;
    }
    let entries = prepared.raw(operation)?;
    guard::call(method, || {
        let mut out: *mut IComponentType = ptr::null_mut();
        let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
        let result = if options.is_some() {
            // SAFETY: `raw` points to a live component type of `session`, which
            // the caller's wrapper holds, `out` and `diagnostics` are live
            // out-pointers, `entries` owns the entry array and borrows
            // `prepared`, which owns their strings until the call returns, and
            // the call runs with the Slang call guard raised.
            unsafe {
                I::link_with_options(
                    raw.as_ptr(),
                    &raw mut out,
                    entries.count(),
                    entries.as_ptr(),
                    &raw mut diagnostics,
                )
            }
        } else {
            // SAFETY: as for `linkWithOptions`, without the entries.
            unsafe { I::link(raw.as_ptr(), &raw mut out, &raw mut diagnostics) }
        };
        // SAFETY: `link` and `linkWithOptions` return a new reference, which
        // can be the input object itself, so the crate adopts it and assumes
        // nothing about whether it is a distinct object, and every
        // diagnostics output carries a new reference or is null.
        let Compiled {
            value: raw,
            diagnostics,
        } = unsafe { blob::take_output(operation, result, out, diagnostics) }?;
        Ok(Compiled {
            value: LinkedProgram {
                raw,
                session: session.clone(),
                entry_point_count,
            },
            diagnostics,
        })
    })
}

/// Lays out the component type `raw` of `session` for `target`, for the
/// public method `method`, and returns the program layout, which borrows the
/// wrapper that holds `raw` and `session` for `'a`.
pub(crate) fn layout<'a, I: ComponentInterface>(
    raw: &'a Owned<I>,
    session: &'a Session,
    target: TargetIndex,
    method: &str,
) -> Result<Compiled<ProgramLayout<'a>>> {
    let operation = Operation::Layout;
    let target = session.slang_target(target, operation)?;
    guard::call(method, || {
        let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
        // SAFETY: `raw` points to a live component type of `session`, which
        // the caller's wrapper holds, `target` is below the target count of
        // the session, `diagnostics` is a live out-pointer, and the call runs
        // with the Slang call guard raised.
        let layout = unsafe { I::get_layout(raw.as_ptr(), target, &raw mut diagnostics) };
        // SAFETY: every diagnostics output carries a new reference or is null.
        let diagnostics = unsafe { blob::take_diagnostics(diagnostics) };
        let layout = NonNull::new(layout.cast::<SlangReflection>())
            .ok_or_else(|| mapping::null(operation, diagnostics.clone()))?;
        Ok(Compiled {
            // SAFETY: `getLayout` returned the program layout of the component
            // type for this target, which the component type owns and which
            // is not counted, and the caller's wrapper, which holds the
            // component type and `session`, is borrowed for `'a`.
            value: unsafe { ProgramLayout::from_slang(layout, session) },
            diagnostics,
        })
    })
}

/// One part of a composition, a borrow of a module, an entry point, a
/// component type, or a type conformance.
///
/// [`Session::compose`] takes a slice of them and combines the parts into
/// one [`ComponentType`]. [`From`] also makes a part from a reference to each
/// of these objects. The enumeration is non-exhaustive, so a later
/// version can add kinds of part, and a `match` on it needs a wildcard arm.
///
/// It borrows an object that holds a Slang object, so it is neither [`Send`]
/// nor [`Sync`].
///
/// # Examples
///
/// See the example of [`Session::compose`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
#[expect(
    clippy::enum_variant_names,
    reason = "each variant is named after the type that it borrows, so the variant that borrows a ComponentType is named ComponentType"
)]
pub enum Component<'a> {
    /// A module, one unit of Slang source.
    Module(&'a Module),
    /// An entry point, a function that a graphics API calls.
    EntryPoint(&'a EntryPoint),
    /// A component type that an earlier composition or specialization
    /// returned.
    ComponentType(&'a ComponentType),
    /// A type conformance, the record that a type implements a Slang
    /// interface.
    TypeConformance(&'a TypeConformance),
}

impl<'a> From<&'a Module> for Component<'a> {
    fn from(module: &'a Module) -> Self {
        Self::Module(module)
    }
}

impl<'a> From<&'a EntryPoint> for Component<'a> {
    fn from(entry_point: &'a EntryPoint) -> Self {
        Self::EntryPoint(entry_point)
    }
}

impl<'a> From<&'a ComponentType> for Component<'a> {
    fn from(component: &'a ComponentType) -> Self {
        Self::ComponentType(component)
    }
}

impl<'a> From<&'a TypeConformance> for Component<'a> {
    fn from(conformance: &'a TypeConformance) -> Self {
        Self::TypeConformance(conformance)
    }
}

impl<'a> Component<'a> {
    fn session(self) -> &'a Session {
        match self {
            Self::Module(module) => module.session(),
            Self::EntryPoint(entry_point) => entry_point.session(),
            Self::ComponentType(component) => component.session(),
            Self::TypeConformance(conformance) => conformance.session(),
        }
    }

    fn entry_point_count(self) -> usize {
        match self {
            Self::Module(_) | Self::TypeConformance(_) => 0,
            Self::EntryPoint(_) => 1,
            Self::ComponentType(component) => component.entry_point_count,
        }
    }

    /// Returns an owning pointer to the part as an `IComponentType`, through
    /// a checked cast with `queryInterface`. The caller raises the Slang call
    /// guard.
    fn component_type(self, operation: Operation) -> Result<Owned<IComponentType>> {
        match self {
            Self::Module(module) => module.raw().cast(operation),
            Self::EntryPoint(entry_point) => entry_point.raw().cast(operation),
            Self::ComponentType(component) => Ok(component.raw.clone()),
            Self::TypeConformance(conformance) => conformance.raw.cast(operation),
        }
    }
}

impl Session {
    /// Combines modules, entry points, and other component types into one
    /// component type, which is called composition.
    ///
    /// A component type is a unit of Slang code that can be linked, such as a
    /// module, an entry point, or a composition of them. To generate code for
    /// an entry point, compose it with its module and link the result. The
    /// entry points of the result are those of the parts, in the order of
    /// the parts, and [`LinkedProgram::entry_point_code`] selects them by that
    /// position.
    ///
    /// # Examples
    ///
    /// This example compiles a compute shader to SPIR-V, the binary shader
    /// format of Vulkan. A compute shader runs as a general computation on
    /// the graphics processing unit (GPU). It needs the Slang shared library
    /// at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_compiler::{CompileTarget, Component, GlobalSession, Session, Target};
    ///
    /// let global = GlobalSession::new()?;
    /// let session = Session::builder(&global)
    ///     .target(Target::new(CompileTarget::Spirv))
    ///     .build()?;
    /// let source = "[shader(\"compute\")] [numthreads(1, 1, 1)] void main() {}";
    /// let module = session
    ///     .load_module_from_source("kernel", "kernel.slang", source)?
    ///     .into_value();
    /// let entry_point = module.entry_point("main")?;
    /// let composed = session
    ///     .compose(&[Component::Module(&module), Component::EntryPoint(&entry_point)])?
    ///     .into_value();
    /// let program = composed.link()?.into_value();
    /// let code = program.entry_point_code(0, session.target_index(0)?)?.into_value();
    /// println!("{} bytes of SPIR-V", code.as_bytes().len());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when a part
    /// belongs to another session, which the crate checks before it calls
    /// Slang, and the kind that Slang's result code maps to when Slang cannot
    /// compose the parts, such as [`ErrorKind::Compile`] with the
    /// diagnostics.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn compose(&self, components: &[Component<'_>]) -> Result<Compiled<ComponentType>> {
        let operation = Operation::Compose;
        let mut entry_point_count: usize = 0;
        for (position, component) in components.iter().enumerate() {
            if !component.session().is_same(self) {
                return Err(other_session(operation, &format!("component {position}")));
            }
            entry_point_count = entry_point_count
                .checked_add(component.entry_point_count())
                .ok_or_else(|| {
                    Error::new(ErrorKind::InvalidArgument, operation).with_detail(
                        "the components have more entry points than a count holds".to_owned(),
                    )
                })?;
        }
        let count = SlangInt::try_from(components.len()).map_err(|error| {
            Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                "{} components are more than Slang takes: {error}",
                components.len()
            ))
        })?;
        guard::call("Session::compose", || {
            let parts = components
                .iter()
                .map(|component| component.component_type(operation))
                .collect::<Result<Vec<_>>>()?;
            let pointers = parts.iter().map(Owned::as_ptr).collect::<Vec<_>>();
            let mut out: *mut IComponentType = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: `self.raw()` points to a live session, used only on this
            // thread. `pointers` holds `count` live component types of this
            // session, which `parts` keeps alive until the call returns, `out`
            // and `diagnostics` are live out-pointers, and the call runs with
            // the Slang call guard raised.
            let result = unsafe {
                guard::abort_on_exception("ISession::createCompositeComponentType", || {
                    slang_compiler_sys::ISession::createCompositeComponentType(
                        self.raw().as_ptr(),
                        pointers.as_ptr(),
                        count,
                        &raw mut out,
                        &raw mut diagnostics,
                    )
                })
            };
            // SAFETY: `createCompositeComponentType` returns a new reference,
            // which can be an input with one more reference, and every
            // diagnostics output carries a new reference or is null.
            let Compiled {
                value: raw,
                diagnostics,
            } = unsafe { blob::take_output(operation, result, out, diagnostics) }?;
            Ok(Compiled {
                value: ComponentType {
                    raw,
                    session: self.clone(),
                    entry_point_count,
                },
                diagnostics,
            })
        })
    }

    /// Records that the type `ty` implements the Slang interface `interface`,
    /// an `interface` declaration of Slang code, as a type conformance.
    ///
    /// Compose type conformances with the code that calls the interface to
    /// choose which implementations dynamic dispatch, the choice of an
    /// implementation at run time, can reach. `id_override` sets the number
    /// that the generated code uses for `ty`, which it holds as a 32-bit
    /// unsigned integer, and `None` lets Slang choose it.
    ///
    /// # Examples
    ///
    /// This example records that a structure implements an interface and
    /// composes the record with a module and its entry point. It takes the
    /// two types as arguments, which a program finds with
    /// [`ProgramLayout::find_type_by_name`](crate::reflection::ProgramLayout::find_type_by_name):
    ///
    /// ```
    /// use slang_compiler::reflection::Type;
    /// use slang_compiler::{Component, ComponentType, EntryPoint, Module, Session};
    ///
    /// fn with_square(
    ///     session: &Session,
    ///     module: &Module,
    ///     entry_point: &EntryPoint,
    ///     square: Type<'_>,
    ///     shape: Type<'_>,
    /// ) -> slang_compiler::Result<ComponentType> {
    ///     let conformance = session.type_conformance(square, shape, None)?.into_value();
    ///     Ok(session
    ///         .compose(&[
    ///             Component::Module(module),
    ///             Component::EntryPoint(entry_point),
    ///             Component::TypeConformance(&conformance),
    ///         ])?
    ///         .into_value())
    /// }
    /// # let _ = with_square;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when `ty` or
    /// `interface` belongs to another session, which the crate checks before
    /// it calls Slang. Returns the kind that Slang's result code maps to when
    /// Slang fails, which for a type that does not implement the interface is
    /// [`ErrorKind::Internal`], because Slang reports that case without a
    /// reason.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn type_conformance(
        &self,
        ty: Type<'_>,
        interface: Type<'_>,
        id_override: Option<u32>,
    ) -> Result<Compiled<TypeConformance>> {
        let operation = Operation::CreateTypeConformance;
        if !ty.session().is_same(self) {
            return Err(other_session(operation, "the type"));
        }
        if !interface.session().is_same(self) {
            return Err(other_session(operation, "the interface"));
        }
        let id = raw_conformance_id(id_override);
        guard::call("Session::type_conformance", || {
            let mut out: *mut ITypeConformance = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: `self.raw()` points to a live session, used only on this
            // thread. `ty` and `interface` are non-null types of this session,
            // which the check above established and which their borrows keep
            // alive, `out` and `diagnostics` are live out-pointers, and the
            // call runs with the Slang call guard raised.
            let result = unsafe {
                guard::abort_on_exception("ISession::createTypeConformanceComponentType", || {
                    slang_compiler_sys::ISession::createTypeConformanceComponentType(
                        self.raw().as_ptr(),
                        ty.as_raw().as_ptr(),
                        interface.as_raw().as_ptr(),
                        &raw mut out,
                        id,
                        &raw mut diagnostics,
                    )
                })
            };
            // SAFETY: `createTypeConformanceComponentType` returns a new
            // reference, and every diagnostics output carries a new reference
            // or is null.
            let Compiled {
                value: raw,
                diagnostics,
            } = unsafe { blob::take_output(operation, result, out, diagnostics) }?;
            Ok(Compiled {
                value: TypeConformance {
                    raw,
                    session: self.clone(),
                },
                diagnostics,
            })
        })
    }
}

/// Converts the identifier of a type conformance to Slang's value, in which
/// -1 lets Slang choose the identifier.
#[expect(
    clippy::expect_used,
    reason = "the bindings exist for 64-bit targets only, where every u32 fits in Slang's integer"
)]
fn raw_conformance_id(id_override: Option<u32>) -> SlangInt {
    id_override.map_or(-1, |id| {
        SlangInt::try_from(id).expect(
            "internal error: a u32 fits in Slang's integer on the 64-bit targets of the bindings",
        )
    })
}

/// The error of an argument of another session.
pub(crate) fn other_session(operation: Operation, what: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
        "{what} belongs to another session, and Slang resolves it only in its own session"
    ))
}

/// A type argument of [`ComponentType::specialize`].
///
/// The enumeration is non-exhaustive, so a later version can add kinds of
/// argument, and a `match` on it needs a wildcard arm.
///
/// It holds a reflection handle, which borrows a Slang object, so it is
/// neither [`Send`] nor [`Sync`].
///
/// # Examples
///
/// See the example of [`ComponentType::specialize`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum SpecializationArg<'a> {
    /// A type, which fills in a generic parameter or a parameter of a Slang
    /// interface type.
    Type(Type<'a>),
}

/// A unit of Slang code that a composition or a specialization returned,
/// which can be specialized and linked.
///
/// A component type is a unit of Slang code that can be linked, such as a
/// module, an entry point, or a composition of them. Get one from
/// [`Session::compose`] or [`ComponentType::specialize`], and link it with
/// [`ComponentType::link`] to get a [`LinkedProgram`], which generates code.
/// Linking does not consume it, so it stays usable.
///
/// A component type holds its [`Session`]. It is neither [`Send`] nor
/// [`Sync`]. [`Clone`] returns another handle to the same component type.
///
/// # Examples
///
/// See the example of [`Session::compose`].
///
/// A component type cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_compiler::ComponentType>();
/// ```
///
/// A component type cannot be shared between threads either, so this example
/// does not compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_compiler::ComponentType>();
/// ```
#[derive(Clone)]
pub struct ComponentType {
    raw: Owned<IComponentType>,
    session: Session,
    entry_point_count: usize,
}

impl ComponentType {
    /// Returns the session that the component type belongs to, which keeps it alive.
    ///
    /// # Examples
    ///
    /// This example tells whether two values of [`ComponentType`] belong to
    /// the same Slang session, by the pointers of their sessions:
    ///
    /// ```
    /// use slang_compiler::ComponentType;
    ///
    /// fn same_session(first: &ComponentType, second: &ComponentType) -> bool {
    ///     first.session().as_raw() == second.session().as_raw()
    /// }
    /// # let _ = same_session;
    /// ```
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Returns the number of entry points of the component type, the
    /// positions that [`LinkedProgram::entry_point_code`] accepts after a
    /// link.
    ///
    /// The crate counts the entry points of each composition and keeps the
    /// count, because Slang reports it only through the layout of a program.
    ///
    /// # Examples
    ///
    /// This example counts the entry points of a composition:
    ///
    /// ```
    /// use slang_compiler::ComponentType;
    ///
    /// fn has_entry_points(composed: &ComponentType) -> bool {
    ///     composed.entry_point_count() > 0
    /// }
    /// # let _ = has_entry_points;
    /// ```
    #[must_use]
    pub fn entry_point_count(&self) -> usize {
        self.entry_point_count
    }

    /// Returns the number of specialization parameters of the component
    /// type, the generic parameters and Slang interface parameters that
    /// [`ComponentType::specialize`] fills in.
    ///
    /// # Examples
    ///
    /// See the example of [`ComponentType::specialize`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::Internal`] when Slang reports a
    /// negative count.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn specialization_param_count(&self) -> Result<usize> {
        guard::call("ComponentType::specialization_param_count", || {
            // SAFETY: `self.raw` points to a live component type of
            // `self.session`, and the call runs with the Slang call guard
            // raised.
            let count = unsafe {
                guard::abort_on_exception("IComponentType::getSpecializationParamCount", || {
                    IComponentType::getSpecializationParamCount(self.raw.as_ptr())
                })
            };
            usize::try_from(count).map_err(|error| {
                Error::new(ErrorKind::Internal, Operation::CountSpecializationParams)
                    .with_detail(format!("Slang reported the count {count}: {error}"))
            })
        })
    }

    /// Fills in the specialization parameters of the component type with
    /// `args`, in order, and returns the specialized component type, which is
    /// called specialization.
    ///
    /// A generic parameter is a type parameter of Slang code, like a type
    /// parameter of a Rust function, and a component type with one cannot
    /// generate code until it is specialized. Find the types with
    /// [`ProgramLayout::find_type_by_name`](crate::reflection::ProgramLayout::find_type_by_name).
    ///
    /// # Examples
    ///
    /// This example specializes a component type with one generic parameter
    /// and generates the code of its entry point. It takes the type as an
    /// argument, which the example of
    /// [`ProgramLayout::find_type_by_name`](crate::reflection::ProgramLayout::find_type_by_name)
    /// shows how to find:
    ///
    /// ```
    /// use slang_compiler::reflection::Type;
    /// use slang_compiler::{Blob, ComponentType, SpecializationArg, TargetIndex};
    ///
    /// fn compile_for(
    ///     composed: &ComponentType,
    ///     value_type: Type<'_>,
    ///     target: TargetIndex,
    /// ) -> slang_compiler::Result<Blob> {
    ///     assert_eq!(composed.specialization_param_count()?, 1);
    ///     let program = composed
    ///         .specialize(&[SpecializationArg::Type(value_type)])?
    ///         .into_value()
    ///         .link()?
    ///         .into_value();
    ///     Ok(program.entry_point_code(0, target)?.into_value())
    /// }
    /// # let _ = compile_for;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when a type
    /// belongs to another session, which the crate checks before it calls
    /// Slang, and the kind that Slang's result code maps to when Slang cannot
    /// specialize, such as [`ErrorKind::Compile`] with the diagnostics for a
    /// wrong number of arguments or a type that does not implement the
    /// interface that a parameter requires.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn specialize(&self, args: &[SpecializationArg<'_>]) -> Result<Compiled<Self>> {
        let operation = Operation::Specialize;
        let raw_args = args
            .iter()
            .enumerate()
            .map(|(position, arg)| match arg {
                SpecializationArg::Type(ty) => {
                    if ty.session().is_same(&self.session) {
                        Ok(RawSpecializationArg {
                            kind: SpecializationArg_Kind::Type,
                            anon0: SpecializationArg_anon0 {
                                r#type: ty.as_raw().as_ptr(),
                            },
                        })
                    } else {
                        Err(other_session(operation, &format!("argument {position}")))
                    }
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let count = SlangInt::try_from(raw_args.len()).map_err(|error| {
            Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                "{} arguments are more than Slang takes: {error}",
                raw_args.len()
            ))
        })?;
        guard::call("ComponentType::specialize", || {
            let mut out: *mut IComponentType = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: `self.raw` points to a live component type of
            // `self.session`. `raw_args` holds `count` arguments, each a
            // non-null type of this session, which the check above established
            // and whose borrows keep it alive. `out` and `diagnostics` are live
            // out-pointers, and the call runs with the Slang call guard raised.
            let result = unsafe {
                guard::abort_on_exception("IComponentType::specialize", || {
                    IComponentType::specialize(
                        self.raw.as_ptr(),
                        raw_args.as_ptr(),
                        count,
                        &raw mut out,
                        &raw mut diagnostics,
                    )
                })
            };
            // SAFETY: `specialize` returns a new reference, which it can set
            // also when it fails, so the crate adopts it either way and the
            // drop releases it on failure, and every diagnostics output carries
            // a new reference or is null.
            let Compiled {
                value: raw,
                diagnostics,
            } = unsafe { blob::take_output(operation, result, out, diagnostics) }?;
            Ok(Compiled {
                value: Self {
                    raw,
                    session: self.session.clone(),
                    entry_point_count: self.entry_point_count,
                },
                diagnostics,
            })
        })
    }

    /// Returns a component type with the same content whose one entry point
    /// has the name `name` in generated code.
    ///
    /// Two specializations of one generic entry point have the same name, so
    /// rename each of them before you compose them into one program. A
    /// renamed component type can also be specialized, which keeps the new
    /// name.
    ///
    /// Reflection reports the new name through
    /// [`EntryPointLayout::name_override`], while [`EntryPointLayout::name`]
    /// and [`ProgramLayout::find_entry_point_by_name`] keep the name of the
    /// source. The SPIR-V, the binary shader format of Vulkan, that
    /// [`LinkedProgram::entry_point_code`] returns holds the new name only when
    /// [`CompilerOptions::vulkan_use_entry_point_name`] is on, and the name
    /// `main` otherwise. An empty `name` keeps the name of the source.
    ///
    /// [`EntryPointLayout::name_override`]: crate::reflection::EntryPointLayout::name_override
    /// [`EntryPointLayout::name`]: crate::reflection::EntryPointLayout::name
    ///
    /// # Examples
    ///
    /// This example combines two specializations of one generic entry point
    /// into one program, with a name for each. `generic` is a composition of
    /// the entry point alone:
    ///
    /// ```
    /// use slang_compiler::reflection::Type;
    /// use slang_compiler::{Component, ComponentType, LinkedProgram, Module, SpecializationArg};
    ///
    /// fn both(
    ///     module: &Module,
    ///     generic: &ComponentType,
    ///     metal: Type<'_>,
    ///     glass: Type<'_>,
    /// ) -> slang_compiler::Result<LinkedProgram> {
    ///     let variant = |material, name| {
    ///         generic
    ///             .specialize(&[SpecializationArg::Type(material)])?
    ///             .into_value()
    ///             .rename_entry_point(name)
    ///     };
    ///     let shade_metal = variant(metal, "shadeMetal")?;
    ///     let shade_glass = variant(glass, "shadeGlass")?;
    ///     let program = module
    ///         .session()
    ///         .compose(&[
    ///             Component::Module(module),
    ///             Component::ComponentType(&shade_metal),
    ///             Component::ComponentType(&shade_glass),
    ///         ])?
    ///         .into_value();
    ///     Ok(program.link()?.into_value())
    /// }
    /// # let _ = both;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when the
    /// component type does not have exactly one entry point or `name` contains
    /// a NUL byte, which the crate checks before it calls Slang, and the kind
    /// that Slang's result code maps to when Slang cannot rename the entry
    /// point.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn rename_entry_point(&self, name: &str) -> Result<Self> {
        let operation = Operation::RenameEntryPoint;
        if self.entry_point_count != 1 {
            return Err(
                Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                    "the component type has {} entry points, and Slang renames the entry point of a component type with exactly one",
                    self.entry_point_count
                )),
            );
        }
        let c_name = c_string(name, operation, "the entry point name")?;
        guard::call("ComponentType::rename_entry_point", || {
            let mut out: *mut IComponentType = ptr::null_mut();
            // SAFETY: `self.raw` points to a live component type of
            // `self.session` with one entry point, which the check above
            // established. `c_name` is a NUL-terminated string that lives
            // until the call returns, and Slang copies it. `out` is a live
            // out-pointer, and the call runs with the Slang call guard raised.
            let result = unsafe {
                guard::abort_on_exception("IComponentType::renameEntryPoint", || {
                    IComponentType::renameEntryPoint(
                        self.raw.as_ptr(),
                        c_name.as_ptr(),
                        &raw mut out,
                    )
                })
            };
            // SAFETY: `renameEntryPoint` returns a new reference, and it has no
            // diagnostics output, so the null pointer stands for none.
            let Compiled { value: raw, .. } =
                unsafe { blob::take_output(operation, result, out, ptr::null_mut()) }?;
            Ok(Self {
                raw,
                session: self.session.clone(),
                entry_point_count: self.entry_point_count,
            })
        })
    }

    /// Links the component type, resolving every module that it depends on,
    /// and returns the linked program, which generates code.
    ///
    /// Linking does not consume the component type. Slang can return the
    /// component type itself as the linked program when nothing more needs
    /// linking.
    ///
    /// # Examples
    ///
    /// See the example of [`Session::compose`].
    ///
    /// # Errors
    ///
    /// Returns the kind that Slang's result code maps to when Slang cannot
    /// link, such as [`ErrorKind::Compile`] with the diagnostics.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn link(&self) -> Result<Compiled<LinkedProgram>> {
        link(
            &self.raw,
            &self.session,
            self.entry_point_count,
            None,
            "ComponentType::link",
        )
    }

    /// Links the component type as [`ComponentType::link`] does, and adds
    /// `options` to the compiler options of the linked program, which apply
    /// when it generates code.
    ///
    /// Slang adds the options to the object that it returns, and that object
    /// is the component type itself whenever nothing more needs linking, as
    /// for a composition of a module with its entry points. The options then
    /// stay in the component type that the caller holds, every later link of
    /// it returns a program with them, and repeated calls add more. For a
    /// module, they stay in the module that the session returns to every
    /// later load of its name. To compile once with other options without
    /// changing a shared object, set the options on the session or on a
    /// [`Target`](crate::Target) instead.
    ///
    /// Slang fixes the options of a program for a target when it first
    /// generates code or metadata for that target, so options added after
    /// that have no effect on that target.
    ///
    /// The recorded Slang applies these options of [`CompilerOptions`]
    /// this way:
    ///
    /// - [`CompilerOptions::force_dx_layout`],
    ///   [`CompilerOptions::force_c_layout`], and
    ///   [`CompilerOptions::glsl_force_scalar_layout`] change the generated
    ///   code as they do on the session, but not the layout that reflection
    ///   reports, which keeps the layout without the option. The code then
    ///   places data where the reflected layout does not, so set these
    ///   options on the session or on a target when a program fills buffers
    ///   from the reflected layout.
    /// - [`CompilerOptions::preserve_parameters`] changes the generated code
    ///   as it does on the session.
    /// - [`CompilerOptions::vulkan_use_entry_point_name`] and
    ///   [`CompilerOptions::debug_info`] have no effect, and neither has
    ///   [`CompilerOptions::language_version`], because Slang reads them
    ///   before linking.
    ///
    /// # Examples
    ///
    /// See the example of [`Module::link_with_options`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when a text
    /// value of `options` contains a NUL byte or there are more options than
    /// Slang takes, and the errors of [`ComponentType::link`].
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn link_with_options(&self, options: &CompilerOptions) -> Result<Compiled<LinkedProgram>> {
        link(
            &self.raw,
            &self.session,
            self.entry_point_count,
            Some(options),
            "ComponentType::link_with_options",
        )
    }

    /// Returns the layout of the component type for the target `target`, the root of
    /// its reflection, which describes where each parameter sits in memory
    /// and in the bindings of the target.
    ///
    /// A binding is a numbered slot of a graphics API through which a shader
    /// reaches one resource, such as a buffer or a texture. The layout
    /// borrows the component type, so it cannot outlive it. Slang creates the layout
    /// once for each target and returns the same layout to every later call.
    ///
    /// Aborts the process, instead of returning an error, when Slang lets a
    /// C++ exception escape while it lays out the parameters, which it does
    /// for a parameter whose type is a chain of 127 or more nested
    /// structures, one inside the other, or of generic types nested as
    /// deeply, just under Slang's nesting limit of 128 levels, such as a
    /// `uniform` parameter or the element type of a `StructuredBuffer`. The
    /// crate then writes one line to standard error that names the call
    /// `IComponentType::getLayout` and aborts before any destructor runs.
    ///
    /// # Examples
    ///
    /// See the example of [`ProgramLayout`](crate::reflection::ProgramLayout).
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when `target`
    /// belongs to another session and is past the end of this session's
    /// targets, which the crate checks before it calls Slang, and an error of
    /// kind [`ErrorKind::Compile`] with the diagnostics, or of kind
    /// [`ErrorKind::Internal`] without them, when Slang returns no layout.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn layout(&self, target: TargetIndex) -> Result<Compiled<ProgramLayout<'_>>> {
        layout(&self.raw, &self.session, target, "ComponentType::layout")
    }

    /// Adopts a component type that the caller obtained through the raw
    /// bindings of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example moves a component type out of the crate and back:
    ///
    /// ```
    /// use slang_compiler::ComponentType;
    ///
    /// fn round_trip(composed: ComponentType) -> ComponentType {
    ///     let count = composed.entry_point_count();
    ///     let (raw, session) = composed.into_raw();
    ///     // SAFETY: `raw` carries the one reference that `into_raw` gave up,
    ///     // of a component type of `session` with `count` entry points, and
    ///     // only this thread uses it.
    ///     unsafe { ComponentType::from_raw(raw, session, count) }
    /// }
    /// # let _ = round_trip;
    /// ```
    ///
    /// # Safety
    ///
    /// The caller guarantees all of these, and breaking any of them is
    /// undefined behaviour:
    ///
    /// - `raw` points to a live component type that the Slang library of the
    ///   build information [`slang_compiler_sys::BUILD_INFO`] created.
    /// - The caller owns one reference to it and transfers that reference.
    /// - `session` is the session that the component type was created in.
    /// - `entry_point_count` is the number of entry points of the component
    ///   type, because the crate checks every entry point position against it
    ///   before it passes the position to Slang.
    /// - The component type is not used on another thread while the returned
    ///   value or a clone of it exists.
    #[must_use]
    pub unsafe fn from_raw(
        raw: NonNull<IComponentType>,
        session: Session,
        entry_point_count: usize,
    ) -> Self {
        // SAFETY: the caller guarantees that `raw` points to a live component
        // type of the Slang of the build and transfers one reference to it.
        let raw = unsafe { Owned::adopt(raw) };
        Self {
            raw,
            session,
            entry_point_count,
        }
    }

    /// Gives up this handle's reference to the component type without
    /// releasing it, and returns the pointer for use with the raw bindings of
    /// `slang-compiler-sys`, together with this handle's handle to its
    /// session.
    ///
    /// The caller then owns the reference and releases it. Keep the returned
    /// [`Session`] until after that release, or pass both back to
    /// [`ComponentType::from_raw`], because a component type of Slang reads
    /// its session in every call and does not keep it alive.
    ///
    /// # Examples
    ///
    /// See the example of [`ComponentType::from_raw`].
    #[must_use]
    pub fn into_raw(self) -> (NonNull<IComponentType>, Session) {
        let Self { raw, session, .. } = self;
        (raw.into_raw(), session)
    }

    /// Returns the pointer to the component type without changing its
    /// reference count, for use with the raw bindings of
    /// `slang-compiler-sys`.
    ///
    /// The pointer is valid only while this handle lives. Every use of it is
    /// unsafe and follows the safety contract of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example passes the pointer on to code that uses the raw
    /// bindings:
    ///
    /// ```
    /// use slang_compiler::slang_compiler_sys::IComponentType;
    /// use slang_compiler::ComponentType;
    ///
    /// fn raw_pointer(composed: &ComponentType) -> *mut IComponentType {
    ///     composed.as_raw().as_ptr()
    /// }
    /// # let _ = raw_pointer;
    /// ```
    #[must_use]
    pub fn as_raw(&self) -> NonNull<IComponentType> {
        self.raw.as_non_null()
    }
}

impl fmt::Debug for ComponentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComponentType")
            .field("raw", &self.raw.as_non_null())
            .field("entry_point_count", &self.entry_point_count)
            .finish_non_exhaustive()
    }
}

/// The record that a type implements a Slang interface, an `interface`
/// declaration that Slang types implement, which a composition can include.
///
/// Get it from [`Session::type_conformance`]. It holds its [`Session`]. It
/// is neither [`Send`] nor [`Sync`]. [`Clone`] returns another handle to the
/// same type conformance.
///
/// # Examples
///
/// See the example of [`Session::type_conformance`].
///
/// A type conformance cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_compiler::TypeConformance>();
/// ```
///
/// A type conformance cannot be shared between threads either, so this example
/// does not compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_compiler::TypeConformance>();
/// ```
#[derive(Clone)]
pub struct TypeConformance {
    raw: Owned<ITypeConformance>,
    session: Session,
}

impl TypeConformance {
    /// Returns the session that the type conformance belongs to, which keeps
    /// it alive.
    ///
    /// # Examples
    ///
    /// This example tells whether two values of [`TypeConformance`] belong
    /// to the same Slang session, by the pointers of their sessions:
    ///
    /// ```
    /// use slang_compiler::TypeConformance;
    ///
    /// fn same_session(first: &TypeConformance, second: &TypeConformance) -> bool {
    ///     first.session().as_raw() == second.session().as_raw()
    /// }
    /// # let _ = same_session;
    /// ```
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Links the type conformance on its own, as [`ComponentType::link`]
    /// does for a component type.
    ///
    /// # Examples
    ///
    /// See the example of [`Session::compose`], which links a composition.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`ComponentType::link`].
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn link(&self) -> Result<Compiled<LinkedProgram>> {
        link(&self.raw, &self.session, 0, None, "TypeConformance::link")
    }

    /// Links the type conformance on its own with compiler options, as
    /// [`ComponentType::link_with_options`] does for a component type.
    ///
    /// The options take effect as the documentation of
    /// [`ComponentType::link_with_options`] describes: which options change the generated code, which change
    /// nothing, and why options added after code was generated for a target
    /// have no effect on it.
    ///
    /// # Examples
    ///
    /// See the example of [`Module::link_with_options`].
    ///
    /// # Errors
    ///
    /// Returns the errors of [`ComponentType::link_with_options`].
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn link_with_options(&self, options: &CompilerOptions) -> Result<Compiled<LinkedProgram>> {
        link(
            &self.raw,
            &self.session,
            0,
            Some(options),
            "TypeConformance::link_with_options",
        )
    }

    /// Returns the layout of the type conformance for the target `target`, the root of
    /// its reflection, which describes where each parameter sits in memory
    /// and in the bindings of the target.
    ///
    /// A binding is a numbered slot of a graphics API through which a shader
    /// reaches one resource, such as a buffer or a texture. The layout
    /// borrows the type conformance, so it cannot outlive it. Slang creates the layout
    /// once for each target and returns the same layout to every later call.
    ///
    /// Aborts the process, instead of returning an error, when Slang lets a
    /// C++ exception escape while it lays out the parameters, which it does
    /// for a parameter whose type is a chain of 127 or more nested
    /// structures, one inside the other, or of generic types nested as
    /// deeply, just under Slang's nesting limit of 128 levels, such as a
    /// `uniform` parameter or the element type of a `StructuredBuffer`. The
    /// crate then writes one line to standard error that names the call
    /// `ITypeConformance::getLayout` and aborts before any destructor runs.
    ///
    /// # Examples
    ///
    /// See the example of [`ProgramLayout`](crate::reflection::ProgramLayout).
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when `target`
    /// belongs to another session and is past the end of this session's
    /// targets, which the crate checks before it calls Slang, and an error of
    /// kind [`ErrorKind::Compile`] with the diagnostics, or of kind
    /// [`ErrorKind::Internal`] without them, when Slang returns no layout.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn layout(&self, target: TargetIndex) -> Result<Compiled<ProgramLayout<'_>>> {
        layout(&self.raw, &self.session, target, "TypeConformance::layout")
    }

    /// Adopts a type conformance that the caller obtained through the raw
    /// bindings of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example moves a type conformance out of the crate and back:
    ///
    /// ```
    /// use slang_compiler::TypeConformance;
    ///
    /// fn round_trip(conformance: TypeConformance) -> TypeConformance {
    ///     let (raw, session) = conformance.into_raw();
    ///     // SAFETY: `raw` carries the one reference that `into_raw` gave up,
    ///     // of a type conformance of `session`, and only this thread uses it.
    ///     unsafe { TypeConformance::from_raw(raw, session) }
    /// }
    /// # let _ = round_trip;
    /// ```
    ///
    /// # Safety
    ///
    /// The caller guarantees all of these, and breaking any of them is
    /// undefined behaviour:
    ///
    /// - `raw` points to a live type conformance that the Slang library of
    ///   the build information [`slang_compiler_sys::BUILD_INFO`] created.
    /// - The caller owns one reference to it and transfers that reference.
    /// - `session` is the session that the type conformance was created in.
    /// - The type conformance is not used on another thread while the
    ///   returned value or a clone of it exists.
    #[must_use]
    pub unsafe fn from_raw(raw: NonNull<ITypeConformance>, session: Session) -> Self {
        // SAFETY: the caller guarantees that `raw` points to a live type
        // conformance of the Slang of the build and transfers one reference to it.
        let raw = unsafe { Owned::adopt(raw) };
        Self { raw, session }
    }

    /// Gives up this handle's reference to the type conformance without
    /// releasing it, and returns the pointer for use with the raw bindings of
    /// `slang-compiler-sys`, together with this handle's handle to its
    /// session.
    ///
    /// The caller then owns the reference and releases it. Keep the returned
    /// [`Session`] until after that release, or pass both back to
    /// [`TypeConformance::from_raw`].
    ///
    /// # Examples
    ///
    /// See the example of [`TypeConformance::from_raw`].
    #[must_use]
    pub fn into_raw(self) -> (NonNull<ITypeConformance>, Session) {
        let Self { raw, session } = self;
        (raw.into_raw(), session)
    }

    /// Returns the pointer to the type conformance without changing its
    /// reference count, for use with the raw bindings of
    /// `slang-compiler-sys`.
    ///
    /// The pointer is valid only while this handle lives. Every use of it is
    /// unsafe and follows the safety contract of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example passes the pointer on to code that uses the raw
    /// bindings:
    ///
    /// ```
    /// use slang_compiler::slang_compiler_sys::ITypeConformance;
    /// use slang_compiler::TypeConformance;
    ///
    /// fn raw_pointer(conformance: &TypeConformance) -> *mut ITypeConformance {
    ///     conformance.as_raw().as_ptr()
    /// }
    /// # let _ = raw_pointer;
    /// ```
    #[must_use]
    pub fn as_raw(&self) -> NonNull<ITypeConformance> {
        self.raw.as_non_null()
    }
}

impl fmt::Debug for TypeConformance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypeConformance")
            .field("raw", &self.raw.as_non_null())
            .finish_non_exhaustive()
    }
}

/// A linked program, a component type that linking returned, which
/// generates code and metadata.
///
/// Slang generates code only for a component type that is fully specialized
/// and linked, so only this type offers code generation. Get it from the
/// method `link` or `link_with_options` of a [`Module`], [`EntryPoint`],
/// [`ComponentType`], or [`TypeConformance`]. Its entry points are those of
/// the component type that was linked, in the same order.
///
/// A linked program holds its [`Session`]. It is neither [`Send`] nor
/// [`Sync`]. [`Clone`] returns another handle to the same program.
///
/// # Examples
///
/// See the example of [`Session::compose`].
///
/// A linked program cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_compiler::LinkedProgram>();
/// ```
///
/// A linked program cannot be shared between threads either, so this example
/// does not compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_compiler::LinkedProgram>();
/// ```
#[derive(Clone)]
pub struct LinkedProgram {
    raw: Owned<IComponentType>,
    session: Session,
    entry_point_count: usize,
}

impl LinkedProgram {
    /// Returns the session that the program belongs to, which keeps it alive.
    ///
    /// # Examples
    ///
    /// This example tells whether two values of [`LinkedProgram`] belong to
    /// the same Slang session, by the pointers of their sessions:
    ///
    /// ```
    /// use slang_compiler::LinkedProgram;
    ///
    /// fn same_session(first: &LinkedProgram, second: &LinkedProgram) -> bool {
    ///     first.session().as_raw() == second.session().as_raw()
    /// }
    /// # let _ = same_session;
    /// ```
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Returns the number of entry points of the program, the positions that
    /// [`LinkedProgram::entry_point_code`] accepts.
    ///
    /// # Examples
    ///
    /// This example generates code for every entry point of a program:
    ///
    /// ```
    /// use slang_compiler::{Blob, LinkedProgram, TargetIndex};
    ///
    /// fn every_entry_point(program: &LinkedProgram, target: TargetIndex) -> slang_compiler::Result<Vec<Blob>> {
    ///     (0..program.entry_point_count())
    ///         .map(|position| Ok(program.entry_point_code(position, target)?.into_value()))
    ///         .collect()
    /// }
    /// # let _ = every_entry_point;
    /// ```
    #[must_use]
    pub fn entry_point_count(&self) -> usize {
        self.entry_point_count
    }

    /// Generates the code of one entry point of the program for one target.
    ///
    /// An entry point is a function of a shader that a graphics API calls,
    /// like `main` in a program. `entry_point` is its position in the program
    /// and `target` selects one target of the session, such as SPIR-V, the
    /// binary shader format of Vulkan.
    ///
    /// Slang can return messages with code that it generated, such as
    /// warnings, in the diagnostics of the returned record. When Slang lacks
    /// an optional library, the diagnostics of a successful generation can
    /// begin with `error`, as the crate documentation describes.
    ///
    /// # Examples
    ///
    /// See the example of [`Session::compose`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when
    /// `entry_point` is not below [`LinkedProgram::entry_point_count`] or
    /// `target` is past the end of the session's targets, and the kind that
    /// Slang's result code maps to when Slang cannot generate the code, such
    /// as [`ErrorKind::Compile`] with the diagnostics.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn entry_point_code(
        &self,
        entry_point: usize,
        target: TargetIndex,
    ) -> Result<Compiled<Blob>> {
        let operation = Operation::GenerateCode;
        let entry_point = self.slang_entry_point(entry_point, operation)?;
        let target = self.session.slang_target(target, operation)?;
        guard::call("LinkedProgram::entry_point_code", || {
            let mut code: *mut ISlangBlob = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: `self.raw` points to a live linked program of
            // `self.session`, `entry_point` and `target` are below the counts
            // of the program and the session, `code` and `diagnostics` are live
            // out-pointers, and the call runs with the Slang call guard raised.
            let result = unsafe {
                guard::abort_on_exception("IComponentType::getEntryPointCode", || {
                    IComponentType::getEntryPointCode(
                        self.raw.as_ptr(),
                        entry_point,
                        target,
                        &raw mut code,
                        &raw mut diagnostics,
                    )
                })
            };
            self.code(operation, result, code, diagnostics)
        })
    }

    /// Generates the code of the whole program for one target, with every
    /// entry point of the program in one output, for targets that support
    /// that, such as SPIR-V, the binary shader format of Vulkan.
    ///
    /// # Examples
    ///
    /// This example generates SPIR-V for a whole program:
    ///
    /// ```
    /// use slang_compiler::{LinkedProgram, TargetIndex};
    ///
    /// fn whole_program(program: &LinkedProgram, spirv: TargetIndex) -> slang_compiler::Result<Vec<u8>> {
    ///     Ok(program.target_code(spirv)?.into_value().to_vec())
    /// }
    /// # let _ = whole_program;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when `target`
    /// is past the end of the session's targets, and the kind that Slang's
    /// result code maps to when Slang cannot generate the code, such as
    /// [`ErrorKind::Compile`] with the diagnostics.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn target_code(&self, target: TargetIndex) -> Result<Compiled<Blob>> {
        let operation = Operation::GenerateCode;
        let target = self.session.slang_target(target, operation)?;
        guard::call("LinkedProgram::target_code", || {
            let mut code: *mut ISlangBlob = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: as in `entry_point_code`, without an entry point.
            let result = unsafe {
                guard::abort_on_exception("IComponentType::getTargetCode", || {
                    IComponentType::getTargetCode(
                        self.raw.as_ptr(),
                        target,
                        &raw mut code,
                        &raw mut diagnostics,
                    )
                })
            };
            self.code(operation, result, code, diagnostics)
        })
    }

    /// Returns the metadata of the code of one entry point for one target,
    /// such as which parameters the code uses, generating the code first
    /// when it does not exist yet.
    ///
    /// # Examples
    ///
    /// See the example of [`Metadata`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when
    /// `entry_point` or `target` is out of range, as for
    /// [`LinkedProgram::entry_point_code`], an error of kind
    /// [`ErrorKind::Compile`] with the diagnostics when the code cannot be
    /// generated, and the kind that Slang's result code maps to for another
    /// failure, such as [`ErrorKind::Unsupported`] when the code has no
    /// metadata.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn entry_point_metadata(
        &self,
        entry_point: usize,
        target: TargetIndex,
    ) -> Result<Compiled<Metadata>> {
        let operation = Operation::ReadMetadata;
        let entry_point = self.slang_entry_point(entry_point, operation)?;
        let target = self.session.slang_target(target, operation)?;
        guard::call("LinkedProgram::entry_point_metadata", || {
            let mut metadata: *mut IMetadata = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: as in `entry_point_code`, with `metadata` as the live
            // out-pointer of the result.
            let result = unsafe {
                guard::abort_on_exception("IComponentType::getEntryPointMetadata", || {
                    IComponentType::getEntryPointMetadata(
                        self.raw.as_ptr(),
                        entry_point,
                        target,
                        &raw mut metadata,
                        &raw mut diagnostics,
                    )
                })
            };
            self.metadata(operation, result, metadata, diagnostics)
        })
    }

    /// Returns the metadata of the code of the whole program for one target,
    /// generating the code first when it does not exist yet.
    ///
    /// # Examples
    ///
    /// This example checks whether the whole program uses the binding 0 of
    /// the descriptor set 0 of Vulkan:
    ///
    /// ```
    /// use slang_compiler::{BindingIndex, BindingSpace, LinkedProgram, ParameterCategory, TargetIndex};
    ///
    /// fn uses_first_binding(program: &LinkedProgram, spirv: TargetIndex) -> slang_compiler::Result<bool> {
    ///     program.target_metadata(spirv)?.into_value().is_parameter_location_used(
    ///         ParameterCategory::DescriptorTableSlot,
    ///         BindingSpace::new(0),
    ///         BindingIndex::new(0),
    ///     )
    /// }
    /// # let _ = uses_first_binding;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when `target`
    /// is past the end of the session's targets, and the kind that Slang's
    /// result code maps to when Slang fails, such as [`ErrorKind::Compile`]
    /// with the diagnostics when the code cannot be generated.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn target_metadata(&self, target: TargetIndex) -> Result<Compiled<Metadata>> {
        let operation = Operation::ReadMetadata;
        let target = self.session.slang_target(target, operation)?;
        guard::call("LinkedProgram::target_metadata", || {
            let mut metadata: *mut IMetadata = ptr::null_mut();
            let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
            // SAFETY: as in `target_code`, with `metadata` as the live
            // out-pointer of the result.
            let result = unsafe {
                guard::abort_on_exception("IComponentType::getTargetMetadata", || {
                    IComponentType::getTargetMetadata(
                        self.raw.as_ptr(),
                        target,
                        &raw mut metadata,
                        &raw mut diagnostics,
                    )
                })
            };
            self.metadata(operation, result, metadata, diagnostics)
        })
    }

    /// Returns the layout of the linked program for the target `target`,
    /// the root of its reflection, which describes where each parameter sits
    /// in memory and in the bindings of the target.
    ///
    /// A binding is a numbered slot of a graphics API through which a shader
    /// reaches one resource, such as a buffer or a texture. The layout
    /// borrows the program, so it cannot outlive it. Slang creates the layout
    /// once for each target and returns the same layout to every later call.
    ///
    /// Aborts the process, instead of returning an error, when Slang lets a
    /// C++ exception escape while it lays out the parameters, which it does
    /// for a parameter whose type is a chain of 127 or more nested
    /// structures, one inside the other, or of generic types nested as
    /// deeply, just under Slang's nesting limit of 128 levels, such as a
    /// generic parameter specialized with `Box<Box<...<Leaf>...>>` nested
    /// 127 times. The crate then writes one line to standard error that
    /// names the call `IComponentType::getLayout` and aborts before any
    /// destructor runs.
    ///
    /// # Examples
    ///
    /// See the example of the crate documentation, and of
    /// [`ProgramLayout`](crate::reflection::ProgramLayout).
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`ErrorKind::InvalidArgument`] when `target`
    /// belongs to another session and is past the end of this session's
    /// targets, which the crate checks before it calls Slang, and an error of
    /// kind [`ErrorKind::Compile`] with the diagnostics, or of kind
    /// [`ErrorKind::Internal`] without them, when Slang returns no layout.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn layout(&self, target: TargetIndex) -> Result<Compiled<ProgramLayout<'_>>> {
        layout(&self.raw, &self.session, target, "LinkedProgram::layout")
    }

    /// Adopts a linked program that the caller obtained through the raw
    /// bindings of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example moves a linked program out of the crate and back:
    ///
    /// ```
    /// use slang_compiler::LinkedProgram;
    ///
    /// fn round_trip(program: LinkedProgram) -> LinkedProgram {
    ///     let count = program.entry_point_count();
    ///     let (raw, session) = program.into_raw();
    ///     // SAFETY: `raw` carries the one reference that `into_raw` gave up,
    ///     // of a linked program of `session` with `count` entry points, and
    ///     // only this thread uses it.
    ///     unsafe { LinkedProgram::from_raw(raw, session, count) }
    /// }
    /// # let _ = round_trip;
    /// ```
    ///
    /// # Safety
    ///
    /// The caller guarantees all of these, and breaking any of them is
    /// undefined behaviour:
    ///
    /// - `raw` points to a live component type that the Slang library of the
    ///   build information [`slang_compiler_sys::BUILD_INFO`] created, and that
    ///   is fully specialized and linked.
    /// - The caller owns one reference to it and transfers that reference.
    /// - `session` is the session that the component type was created in.
    /// - `entry_point_count` is the number of entry points of the component
    ///   type, because the crate checks every entry point position against it
    ///   before it passes the position to Slang.
    /// - The program is not used on another thread while the returned value
    ///   or a clone of it exists.
    #[must_use]
    pub unsafe fn from_raw(
        raw: NonNull<IComponentType>,
        session: Session,
        entry_point_count: usize,
    ) -> Self {
        // SAFETY: the caller guarantees that `raw` points to a live linked
        // component type of the Slang of the build and transfers one reference to it.
        let raw = unsafe { Owned::adopt(raw) };
        Self {
            raw,
            session,
            entry_point_count,
        }
    }

    /// Gives up this handle's reference to the program without releasing it,
    /// and returns the pointer for use with the raw bindings of
    /// `slang-compiler-sys`, together with this handle's handle to its
    /// session.
    ///
    /// The caller then owns the reference and releases it. Keep the returned
    /// [`Session`] until after that release, or pass both back to
    /// [`LinkedProgram::from_raw`], because a program of Slang reads its
    /// session in every call and does not keep it alive.
    ///
    /// # Examples
    ///
    /// See the example of [`LinkedProgram::from_raw`].
    #[must_use]
    pub fn into_raw(self) -> (NonNull<IComponentType>, Session) {
        let Self { raw, session, .. } = self;
        (raw.into_raw(), session)
    }

    /// Returns the pointer to the program without changing its reference
    /// count, for use with the raw bindings of `slang-compiler-sys`.
    ///
    /// The pointer is valid only while this handle lives. Every use of it is
    /// unsafe and follows the safety contract of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example passes the pointer on to code that uses the raw
    /// bindings:
    ///
    /// ```
    /// use slang_compiler::slang_compiler_sys::IComponentType;
    /// use slang_compiler::LinkedProgram;
    ///
    /// fn raw_pointer(program: &LinkedProgram) -> *mut IComponentType {
    ///     program.as_raw().as_ptr()
    /// }
    /// # let _ = raw_pointer;
    /// ```
    #[must_use]
    pub fn as_raw(&self) -> NonNull<IComponentType> {
        self.raw.as_non_null()
    }

    /// Checks an entry point position against the count of the program
    /// before it reaches Slang, which indexes without a check.
    fn slang_entry_point(&self, position: usize, operation: Operation) -> Result<SlangInt> {
        if position >= self.entry_point_count {
            return Err(Error::new(ErrorKind::InvalidArgument, operation)
                .with_subject(format!("`{position}`"))
                .with_detail(format!(
                    "the program has {} entry points, numbered from 0",
                    self.entry_point_count
                )));
        }
        SlangInt::try_from(position).map_err(|error| {
            Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                "entry point {position} does not fit Slang's index: {error}"
            ))
        })
    }

    /// Finishes a call that returns code. The caller raises the guard.
    fn code(
        &self,
        operation: Operation,
        result: SlangResult,
        code: *mut ISlangBlob,
        diagnostics: *mut ISlangBlob,
    ) -> Result<Compiled<Blob>> {
        // SAFETY: `getEntryPointCode` and `getTargetCode` return a new blob
        // reference or leave the output null, and every diagnostics output
        // carries a new reference or is null.
        let Compiled {
            value: code,
            diagnostics,
        } = unsafe { blob::take_output(operation, result, code, diagnostics) }?;
        match Blob::new(code, self.session.clone(), operation) {
            Ok(value) => Ok(Compiled { value, diagnostics }),
            Err(error) => Err(error.with_diagnostics(diagnostics)),
        }
    }

    /// Finishes a call that returns metadata. The caller raises the guard.
    fn metadata(
        &self,
        operation: Operation,
        result: SlangResult,
        metadata: *mut IMetadata,
        diagnostics: *mut ISlangBlob,
    ) -> Result<Compiled<Metadata>> {
        // SAFETY: `getEntryPointMetadata` and `getTargetMetadata` return a new
        // reference or leave the output null, and every diagnostics output
        // carries a new reference or is null.
        let Compiled {
            value: metadata,
            diagnostics,
        } = unsafe { blob::take_output(operation, result, metadata, diagnostics) }?;
        Ok(Compiled {
            value: Metadata::new(metadata, self.session.clone()),
            diagnostics,
        })
    }
}

impl fmt::Debug for LinkedProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkedProgram")
            .field("raw", &self.raw.as_non_null())
            .field("entry_point_count", &self.entry_point_count)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr;

    use slang_compiler_sys::{CompilerOptionName, SlangResult};

    use super::{Component, ComponentType, LinkedProgram};
    use crate::fake::{
        self, Code, Compose, Event, FAKE_CODE, FAKE_DIAGNOSTICS, FAKE_ENTRY_POINT, FAKE_LAYOUT,
        FAKE_MODULE, FAKE_SESSION, FakeSession, Layout, Link, Log, OptionSnapshot, Script,
        Specialize,
    };
    use crate::guard;

    #[test]
    fn a_conformance_identifier_is_passed_unchanged_and_none_is_minus_one() {
        assert_eq!(super::raw_conformance_id(None), -1);
        assert_eq!(super::raw_conformance_id(Some(0)), 0);
        assert_eq!(super::raw_conformance_id(Some(3)), 3);
        assert_eq!(super::raw_conformance_id(Some(u32::MAX)), 4_294_967_295);
    }
    use crate::{
        BindingIndex, BindingSpace, CompilerOptions, ErrorKind, GlobalSession, Module, Operation,
        OptimizationLevel, ParameterCategory, Session,
    };

    struct Fixture {
        log: Log,
        global: GlobalSession,
        session: Session,
        module: Module,
    }

    impl Fixture {
        fn new(target_count: usize) -> Self {
            let log = Log::new();
            let global = fake::global_session(&log);
            let session = fake::session(&global, target_count);
            let module = session
                .load_module_from_source("kernel", "kernel.slang", "void main() {}")
                .expect("the fake loads the module")
                .into_value();
            Self {
                log,
                global,
                session,
                module,
            }
        }

        fn script(&self) -> &Script {
            // SAFETY: `self.session` keeps the fake session alive while the
            // returned reference borrows `self`.
            unsafe { FakeSession::script(self.session.as_raw()) }
        }

        fn composed(&self) -> ComponentType {
            let entry_point = self
                .module
                .entry_point(FAKE_ENTRY_POINT)
                .expect("the fake finds its entry point");
            self.session
                .compose(&[
                    Component::Module(&self.module),
                    Component::EntryPoint(&entry_point),
                ])
                .expect("the fake composes")
                .into_value()
        }

        fn program(&self) -> LinkedProgram {
            self.composed().link().expect("the fake links").into_value()
        }
    }

    #[test]
    fn a_negative_specialization_parameter_count_is_internal() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        fixture.script().count.set(Some(-1));
        let error = composed
            .specialization_param_count()
            .expect_err("a negative count fails");
        assert_eq!(error.kind(), ErrorKind::Internal);
        assert_eq!(error.operation(), Operation::CountSpecializationParams);
        assert!(
            error.to_string().contains("Slang reported the count -1"),
            "{error}"
        );
    }

    #[test]
    fn compose_holds_its_parts_and_counts_their_entry_points() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        assert_eq!(composed.entry_point_count(), 1);
        assert_eq!(composed.specialization_param_count().ok(), Some(1));
        assert!(
            fixture
                .log
                .events()
                .contains(&Event::query(FAKE_MODULE, true))
        );
        assert!(
            fixture
                .log
                .events()
                .contains(&Event::query("entry_point", true))
        );
        drop(composed);
        assert!(fixture.log.events().contains(&Event::freed("composite")));
    }

    #[test]
    fn compose_of_one_part_returns_that_part() {
        let fixture = Fixture::new(1);
        let composed = fixture
            .session
            .compose(&[Component::Module(&fixture.module)])
            .expect("the fake composes")
            .into_value();
        assert_eq!(
            composed.as_raw().cast::<()>(),
            fixture.module.as_raw().cast::<()>()
        );
        assert_eq!(composed.entry_point_count(), 0);
    }

    #[test]
    fn compose_rejects_a_part_of_another_session_before_any_call() {
        let fixture = Fixture::new(1);
        let other = fake::session(&fixture.global, 1);
        let before = fake::calls(&fixture.log);
        let error = other
            .compose(&[Component::Module(&fixture.module)])
            .expect_err("the module belongs to another session");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Compose);
        assert_eq!(
            error.to_string(),
            "cannot compose component types: component 0 belongs to another session, and Slang resolves it only in its own session"
        );
        assert_eq!(fake::calls(&fixture.log), before);
    }

    #[test]
    fn compose_failure_is_a_compile_error_with_the_diagnostics() {
        let fixture = Fixture::new(1);
        fixture.script().compose.set(Compose::Fail);
        let error = fixture
            .session
            .compose(&[Component::Module(&fixture.module)])
            .expect_err("the fake fails");
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(error.diagnostics().as_str(), FAKE_DIAGNOSTICS);
    }

    #[test]
    fn link_that_returns_its_input_is_adopted_and_released_once() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        let program = composed.link().expect("the fake links").into_value();
        assert_eq!(program.as_raw(), composed.as_raw());
        assert_eq!(program.entry_point_count(), 1);
        drop(composed);
        assert!(!fixture.log.events().contains(&Event::freed("composite")));
        drop(program);
        assert!(fixture.log.events().contains(&Event::freed("composite")));
    }

    #[test]
    fn link_that_returns_a_new_object_releases_it_before_its_input() {
        let fixture = Fixture::new(1);
        fixture.script().link.set(Link::NewObject);
        let composed = fixture.composed();
        let program = composed.link().expect("the fake links").into_value();
        assert_ne!(program.as_raw(), composed.as_raw());
        drop(composed);
        drop(program);
        assert_eq!(
            fake::releases(&fixture.log, &["linked", "composite"])
                .into_iter()
                .filter(|event| matches!(event, Event::Freed { .. }))
                .collect::<Vec<_>>(),
            [Event::freed("linked"), Event::freed("composite")]
        );
    }

    #[test]
    fn link_failure_returns_the_diagnostics() {
        let fixture = Fixture::new(1);
        fixture.script().link.set(Link::Fail);
        let error = fixture.module.link().expect_err("the fake fails");
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(error.operation(), Operation::Link);
        assert_eq!(error.code(), Some(SlangResult::SLANG_FAIL.0));
        assert_eq!(error.diagnostics().as_str(), FAKE_DIAGNOSTICS);
        assert!(fixture.log.events().contains(&Event::freed("diagnostics")));
    }

    #[test]
    fn link_with_options_passes_the_entries_and_rejects_a_nul_byte_first() {
        let fixture = Fixture::new(1);
        let options = CompilerOptions::new().optimization(OptimizationLevel::Maximal);
        let program = fixture
            .module
            .link_with_options(&options)
            .expect("the fake links")
            .into_value();
        assert_eq!(program.entry_point_count(), 0);
        assert!(fixture.log.events().contains(&Event::LinkWithOptions {
            object: FAKE_MODULE,
            options: vec![OptionSnapshot::Int(
                CompilerOptionName::Optimization.0,
                OptimizationLevel::Maximal.to_raw().0.cast_signed(),
                0
            )],
        }));
        let before = fake::calls(&fixture.log);
        let options = CompilerOptions::new().disable_warning("a\0b");
        let error = fixture
            .module
            .link_with_options(&options)
            .expect_err("a NUL byte is rejected");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Link);
        assert_eq!(fake::calls(&fixture.log), before);
    }

    #[test]
    fn specialize_returns_a_new_component_type_with_the_entry_point_count() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        let specialized = composed
            .specialize(&[])
            .expect("the fake specializes")
            .into_value();
        assert_eq!(specialized.entry_point_count(), 1);
        assert_ne!(specialized.as_raw(), composed.as_raw());
    }

    #[test]
    fn specialize_that_fails_with_an_output_releases_the_output() {
        for mode in [Specialize::FailWithOutput, Specialize::FailWithoutOutput] {
            let fixture = Fixture::new(1);
            fixture.script().specialize.set(mode);
            let error = fixture
                .composed()
                .specialize(&[])
                .expect_err("the fake fails");
            assert_eq!(error.kind(), ErrorKind::Compile);
            assert_eq!(error.operation(), Operation::Specialize);
            assert_eq!(error.diagnostics().as_str(), FAKE_DIAGNOSTICS);
            assert_eq!(
                fixture.log.events().contains(&Event::freed("specialized")),
                mode == Specialize::FailWithOutput
            );
        }
    }

    #[test]
    fn rename_entry_point_returns_a_new_component_type_that_holds_its_input() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        let renamed = composed
            .rename_entry_point("shadeMetal")
            .expect("the fake renames");
        assert_ne!(renamed.as_raw(), composed.as_raw());
        assert_eq!(renamed.entry_point_count(), 1);
        assert_eq!(
            fake::calls(&fixture.log).last(),
            Some(&Event::rename_entry_point("composite", "shadeMetal"))
        );
        drop(composed);
        assert!(!fixture.log.events().contains(&Event::freed("composite")));
        drop(renamed);
        assert_eq!(
            fake::releases(&fixture.log, &["renamed", "composite"])
                .into_iter()
                .filter(|event| matches!(event, Event::Freed { .. }))
                .collect::<Vec<_>>(),
            [Event::freed("renamed"), Event::freed("composite")]
        );
    }

    #[test]
    fn rename_entry_point_checks_the_count_and_the_name_before_any_call() {
        let fixture = Fixture::new(1);
        let entry_point = fixture
            .module
            .entry_point(FAKE_ENTRY_POINT)
            .expect("the fake finds its entry point");
        let compose = |parts: &[Component<'_>]| {
            fixture
                .session
                .compose(parts)
                .expect("the fake composes")
                .into_value()
        };
        let none = compose(&[Component::Module(&fixture.module)]);
        let one = fixture.composed();
        let two = compose(&[
            Component::EntryPoint(&entry_point),
            Component::EntryPoint(&entry_point),
        ]);
        let before = fake::calls(&fixture.log);
        let cases = [
            (
                none,
                "shade",
                "cannot rename an entry point: the component type has 0 entry points, and Slang renames the entry point of a component type with exactly one",
            ),
            (
                two,
                "shade",
                "cannot rename an entry point: the component type has 2 entry points, and Slang renames the entry point of a component type with exactly one",
            ),
            (
                one,
                "a\0b",
                "cannot rename an entry point: the entry point name contains a NUL byte at byte 1, which Slang cannot take",
            ),
        ];
        for (component, name, message) in cases {
            let error = component
                .rename_entry_point(name)
                .expect_err("the argument is invalid");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::RenameEntryPoint);
            assert_eq!(error.to_string(), message);
        }
        assert_eq!(fake::calls(&fixture.log), before);
    }

    #[test]
    fn rename_entry_point_failure_is_an_internal_error() {
        let fixture = Fixture::new(1);
        fixture.script().rename_fails.set(true);
        let error = fixture
            .composed()
            .rename_entry_point("shade")
            .expect_err("the fake fails");
        assert_eq!(error.kind(), ErrorKind::Internal);
        assert_eq!(error.operation(), Operation::RenameEntryPoint);
        assert_eq!(error.code(), Some(SlangResult::SLANG_FAIL.0));
    }

    #[test]
    fn entry_point_code_returns_the_blob_and_the_diagnostics_of_a_success() {
        let fixture = Fixture::new(1);
        fixture.script().code.set(Code::WithDiagnostics);
        let program = fixture.program();
        let target = fixture.session.target_index(0).expect("one target");
        let compiled = program
            .entry_point_code(0, target)
            .expect("the fake generates code");
        assert_eq!(compiled.diagnostics.as_str(), FAKE_DIAGNOSTICS);
        assert_eq!(compiled.value.as_bytes(), FAKE_CODE);
        assert_eq!(compiled.value.to_vec(), FAKE_CODE);
        let code = program
            .target_code(target)
            .expect("the fake generates code");
        assert_eq!(code.value.as_bytes(), FAKE_CODE);
    }

    #[test]
    fn entry_point_code_checks_the_entry_point_and_the_target_before_any_call() {
        let fixture = Fixture::new(1);
        let program = fixture.program();
        let wider = fake::session(&fixture.global, 2);
        let past = wider.target_index(1).expect("two targets");
        let first = fixture.session.target_index(0).expect("one target");
        let before = fake::calls(&fixture.log);
        let error = program
            .entry_point_code(1, first)
            .expect_err("the program has one entry point");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            "cannot generate code `1`: the program has 1 entry points, numbered from 0"
        );
        for error in [
            program.entry_point_code(0, past).map(drop),
            program.target_code(past).map(drop),
            program.entry_point_metadata(0, past).map(drop),
            program.target_metadata(past).map(drop),
        ]
        .map(|result| result.expect_err("the target is past the end"))
        {
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert!(
                error.to_string().contains("target 1 is past the end"),
                "{error}"
            );
        }
        assert_eq!(fake::calls(&fixture.log), before);
    }

    #[test]
    fn code_that_fails_with_an_output_releases_the_output() {
        let fixture = Fixture::new(1);
        fixture.script().code.set(Code::FailWithOutput);
        let program = fixture.program();
        let target = fixture.session.target_index(0).expect("one target");
        let error = program
            .entry_point_code(0, target)
            .expect_err("the fake fails");
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert!(fixture.log.events().contains(&Event::freed("code")));
    }

    #[test]
    fn metadata_after_a_failed_generation_is_a_compile_error() {
        let fixture = Fixture::new(1);
        fixture.script().code.set(Code::NotAvailable);
        let program = fixture.program();
        let target = fixture.session.target_index(0).expect("one target");
        let error = program
            .entry_point_metadata(0, target)
            .expect_err("the fake fails");
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(error.operation(), Operation::ReadMetadata);
        assert_eq!(error.code(), Some(SlangResult::SLANG_E_NOT_AVAILABLE.0));
    }

    #[test]
    fn metadata_reports_the_used_locations() {
        let fixture = Fixture::new(1);
        let program = fixture.program();
        let target = fixture.session.target_index(0).expect("one target");
        for metadata in [
            program.entry_point_metadata(0, target),
            program.target_metadata(target),
        ] {
            let metadata = metadata.expect("the fake returns metadata").into_value();
            let used = |space, index| {
                metadata
                    .is_parameter_location_used(
                        ParameterCategory::DescriptorTableSlot,
                        BindingSpace::new(space),
                        BindingIndex::new(index),
                    )
                    .expect("the fake answers")
            };
            assert!(used(0, 0));
            assert!(!used(0, 1));
        }
    }

    #[test]
    fn a_linked_program_works_after_every_other_handle_is_dropped() {
        let fixture = Fixture::new(1);
        let program = fixture.program();
        let target = fixture.session.target_index(0).expect("one target");
        let Fixture {
            log,
            global,
            session,
            module,
        } = fixture;
        drop(module);
        drop(session);
        drop(global);
        let code = program
            .entry_point_code(0, target)
            .expect("the program keeps its session alive")
            .into_value();
        drop(program);
        assert!(!log.events().contains(&Event::freed(FAKE_SESSION)));
        drop(code);
        let freed = log
            .events()
            .into_iter()
            .filter(|event| matches!(event, Event::Freed { .. }))
            .collect::<Vec<_>>();
        let position = |name| {
            freed
                .iter()
                .position(|event| *event == Event::freed(name))
                .expect("every object is freed")
        };
        assert!(position("composite") < position(FAKE_SESSION));
        assert!(position("code") < position(FAKE_SESSION));
        assert!(position(FAKE_SESSION) < position("global"));
    }

    #[test]
    fn into_raw_and_from_raw_hand_component_types_over() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        let count = composed.entry_point_count();
        let (raw, session) = composed.into_raw();
        // SAFETY: `raw` carries the reference that `into_raw` gave up, of a
        // component type of `session` with `count` entry points.
        let composed = unsafe { ComponentType::from_raw(raw, session, count) };
        let program = composed.link().expect("the fake links").into_value();
        let (raw, session) = program.into_raw();
        // SAFETY: as above, for a linked program.
        let program = unsafe { LinkedProgram::from_raw(raw, session, count) };
        assert_eq!(program.entry_point_count(), 1);
    }

    #[test]
    fn layout_returns_the_layout_of_the_component_with_its_diagnostics() {
        let fixture = Fixture::new(2);
        fixture.script().layout.set(Layout::WithDiagnostics);
        let program = fixture.program();
        let target = fixture.session.target_index(1).expect("a second target");
        let layout = program.layout(target).expect("the fake lays out");
        assert_eq!(layout.diagnostics.as_str(), FAKE_DIAGNOSTICS);
        assert_eq!(
            layout.value.as_raw().as_ptr().cast_const().cast::<u8>(),
            ptr::from_ref(&FAKE_LAYOUT)
        );
        assert!(
            fixture
                .log
                .events()
                .contains(&Event::check_target("composite", 1)),
            "{:?}",
            fixture.log.events()
        );
    }

    #[test]
    fn layout_without_a_result_is_an_error_with_or_without_diagnostics() {
        let fixture = Fixture::new(1);
        let composed = fixture.composed();
        let target = fixture.session.target_index(0).expect("a target");
        let error = composed.layout(target).expect_err("a null layout fails");
        assert_eq!(error.kind(), ErrorKind::Internal);
        assert_eq!(error.operation(), Operation::Layout);
        assert_eq!(error.code(), None);
        fixture.script().layout.set(Layout::NullWithDiagnostics);
        let error = composed.layout(target).expect_err("a null layout fails");
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(error.diagnostics().as_str(), FAKE_DIAGNOSTICS);
    }

    #[test]
    fn layout_checks_the_target_before_any_call() {
        let fixture = Fixture::new(1);
        let program = fixture.program();
        let other = fake::session(&fixture.global, 3);
        let past_the_end = other.target_index(2).expect("a third target");
        let before = fixture.log.events().len();
        let error = program
            .layout(past_the_end)
            .expect_err("a target past the end fails");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Layout);
        assert!(
            !fixture.log.events()[before..]
                .iter()
                .any(|event| *event == Event::call("composite", "getLayout")),
            "{:?}",
            fixture.log.events()
        );
    }

    #[test]
    fn layout_panics_while_the_guard_is_raised_without_calling_slang() {
        let fixture = Fixture::new(1);
        let program = fixture.program();
        let target = fixture.session.target_index(0).expect("a target");
        let before = fixture.log.events().len();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _raised = guard::raise();
            let _layout = program.layout(target);
        }))
        .expect_err("a reentrant call panics");
        assert!(
            fake::panic_message(&*panic).starts_with("reentrant call: LinkedProgram::layout"),
            "{}",
            fake::panic_message(&*panic)
        );
        assert_eq!(fixture.log.events().len(), before);
    }
}

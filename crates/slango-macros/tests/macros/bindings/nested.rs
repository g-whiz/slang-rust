pub(crate) mod scale {
    slango_macros::shader!("../shaders/scale.slang");
}

slango_macros::shader!(
    /// The kernels of another file, in a module that the macro declares.
    pub(crate) mod declared = "../shaders/saxpy.slang"
);

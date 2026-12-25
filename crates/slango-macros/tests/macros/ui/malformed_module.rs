slango_macros::shader!(5);
slango_macros::shader!(blur = "vector3.slang");
slango_macros::shader!(pub(crate) "vector3.slang");
slango_macros::shader!(#[cfg(test)] struct blur = "vector3.slang");
slango_macros::shader!(mod = "vector3.slang");
slango_macros::shader!(mod type = "vector3.slang");
slango_macros::shader!(mod blur "vector3.slang");
slango_macros::shader!(mod blur { "vector3.slang" });
slango_macros::shader!(mod blur = vector3.slang);
slango_macros::shader!(mod blur = "vector3.slang"suffix);
slango_macros::shader!(mod blur = "vector3.slang";);

fn main() {}

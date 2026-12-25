mod saxpy {
    slango_macros::shader!("../shaders/saxpy.slang");
}

fn main() {
    let load: fn(&slango::Device) -> slango::Result<saxpy::Shader> = saxpy::Shader::load;
    let _ = load;
    let kernel: fn(&saxpy::Shader) -> slango::Result<saxpy::Saxpy> = saxpy::Shader::saxpy;
    let _ = kernel;
    assert_eq!(saxpy::Saxpy::THREAD_GROUP_SIZE, [64, 1, 1]);
}

//! The tests of the shaders that can write into a buffer whose handles the
//! crate knows.

use std::io::Write as _;

use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, ColourLoadOp, CommandEncoder, ComputePipeline,
    DescriptorHandle, Device, Format, HitGroupDesc, Operation, RayTracingPipelineDesc,
    RayTracingSizes, RenderPassDesc, RenderPipelineDesc, ResourceTable, ShaderTableDesc,
};

use super::writes::{assert_overwritten, full_of};
use super::{
    GATHER, PIPELINE_NEEDS, handle_buffer, invalid, one_value, queue, set_handle, table, target,
    uints,
};
use crate::common::{
    bindless_device, float_buffer, link_all, pipeline, read, record, record_rays, record_run,
    set_buffer, submit,
};

/// A kernel that writes numbers.
const WRITE: &str = r#"
RWStructuredBuffer<uint2> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { values[1] = uint2(7, 7); }
"#;

/// A kernel that writes numbers through an address.
const WRITE_ADDRESS: &str = r#"
uniform uint2* values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { values[1] = uint2(7, 7); }
"#;

/// A kernel that writes numbers through a handle.
const WRITE_HANDLE: &str = r#"
uniform DescriptorHandle<RWStructuredBuffer<uint2>> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { values[1] = uint2(7, 7); }
"#;

/// A kernel that copies a handle and reads nothing through it.
const COPY: &str = r#"
typealias H = DescriptorHandle<StructuredBuffer<float>>;
StructuredBuffer<H> source;
RWStructuredBuffer<H> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { values[1] = source[1]; }
"#;

/// A program that writes numbers for each pixel of a triangle.
const DRAW_WRITE: &str = r#"
RWStructuredBuffer<uint2> values;

[shader("vertex")]
float4 vertexMain(uint id : SV_VertexID) : SV_Position
{
    return float4(float(id / 2) * 4.0 - 1.0, float(id % 2) * 4.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target
{
    values[1] = uint2(7, 7);
    return float4(1.0);
}
"#;

/// A program whose ray generation shader writes numbers.
const TRACE_WRITE: &str = r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, closesthit); };
RWStructuredBuffer<uint2> values;

[shader("raygeneration")]
void rayGen() { values[1] = uint2(7, 7); }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = 0.0;
}
"#;

const UNKNOWN: &str = "whose handles are not known";

#[test]
fn a_compute_pass_that_binds_a_buffer_of_handles_as_read_write_overwrites_them() {
    let Some((device, messages)) = bindless_device(
        "a_compute_pass_that_binds_a_buffer_of_handles_as_read_write_overwrites_them",
        &[],
    ) else {
        return;
    };
    let kernel = pipeline(&device, "write", WRITE);
    assert_overwritten(&device, 16, |encoder, buffer| {
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_buffer(root, "values", buffer)
        });
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_upload_of_the_whole_buffer_after_a_shader_write_of_the_encoder_gives_the_handles() {
    let Some((device, messages)) = bindless_device(
        "an_upload_of_the_whole_buffer_after_a_shader_write_of_the_encoder_gives_the_handles",
        &[],
    ) else {
        return;
    };
    let queue = queue(&device);
    let mut table = table(&device);
    let handle = table
        .add_buffer(&one_value(&device, 5.0))
        .expect("the buffer joins the table");
    let handles = [(0, handle), (8, handle)];
    let data = [handle.to_bytes(), handle.to_bytes()].concat();
    let usage = BufferUsage::SHADER_RESOURCE
        | BufferUsage::UNORDERED_ACCESS
        | BufferUsage::COPY_DESTINATION;
    let desc = BufferDesc::new(16, usage).with_element_size(8);
    let buffer = device
        .create_buffer_with_handles(&desc, &data, 8, &handles)
        .expect("slang-rhi creates the buffer");
    let write = pipeline(&device, "write", WRITE);
    submit(&queue, |encoder| {
        record_run(encoder, &write, [1, 1, 1], |root| {
            set_buffer(root, "values", &buffer)
        });
        encoder
            .upload_buffer_with_handles(&buffer, 0, &data, 8, &handles)
            .expect("the upload is recorded");
    });
    let places = uints(&device, [1, 0]);
    let results = float_buffer(&device, &[-1.0]);
    let gather = pipeline(&device, "gather", GATHER);
    submit(&queue, |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &gather, [1, 1, 1], |root| {
            set_buffer(root, "buffers", &buffer)?;
            set_buffer(root, "places", &places)?;
            set_buffer(root, "results", &results)
        });
    });
    assert_eq!(read(&device, &results), [5.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_that_copies_a_handle_ends_the_trust_in_the_handles_of_the_destination() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_that_copies_a_handle_ends_the_trust_in_the_handles_of_the_destination",
        &[],
    ) else {
        return;
    };
    let mut other = table(&device);
    let foreign = other
        .add_buffer(&one_value(&device, 9.0))
        .expect("the buffer joins the table");
    let source = handle_buffer(&device, &[foreign, foreign]);
    let kernel = pipeline(&device, "copy", COPY);
    assert_overwritten(&device, 16, |encoder, buffer| {
        encoder
            .attach_resource_table(&other)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_buffer(root, "source", &source)?;
            set_buffer(root, "values", buffer)
        });
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_that_gives_a_shader_the_address_of_a_buffer_of_handles_overwrites_them() {
    let Some((device, messages)) = bindless_device(
        "a_pass_that_gives_a_shader_the_address_of_a_buffer_of_handles_overwrites_them",
        &[],
    ) else {
        return;
    };
    if cfg!(windows) {
        let _ignored = writeln!(
            std::io::stderr(),
            "slang-rhi bindless test skipped: a_pass_that_gives_a_shader_the_address_of_a_buffer_of_handles_overwrites_them needs pointers in shaders, which Direct3D 12 lacks"
        );
        return;
    }
    let kernel = pipeline(&device, "write_address", WRITE_ADDRESS);
    assert_overwritten(&device, 16, |encoder, buffer| {
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            let offset = root.offset_of("values")?;
            root.set_buffer_address(offset, buffer, 0)
        });
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_render_pass_that_binds_a_buffer_of_handles_as_read_write_overwrites_them() {
    let Some((device, messages)) = bindless_device(
        "a_render_pass_that_binds_a_buffer_of_handles_as_read_write_overwrites_them",
        &[],
    ) else {
        return;
    };
    let linked = link_all(
        device.slang_session(),
        "draw_write",
        DRAW_WRITE,
        &["vertexMain", "fragmentMain"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .expect("slang-rhi creates the render pipeline");
    let target = target(&device);
    assert_overwritten(&device, 16, |encoder, buffer| {
        let desc = RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4]));
        encoder
            .render_pass(&desc, |pass| {
                pass.bind_pipeline(&pipeline, |root| set_buffer(root, "values", buffer))?;
                pass.draw(3, 1)
            })
            .expect("the pass records");
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_vertex_shader_that_binds_a_buffer_of_handles_as_read_write_overwrites_them() {
    const SOURCE: &str = r#"
RWStructuredBuffer<uint2> values;

[shader("vertex")]
float4 vertexMain(uint id : SV_VertexID) : SV_Position
{
    values[1] = uint2(7, 7);
    return float4(float(id / 2) * 4.0 - 1.0, float(id % 2) * 4.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target { return float4(1.0); }
"#;
    let Some((device, messages)) = bindless_device(
        "a_vertex_shader_that_binds_a_buffer_of_handles_as_read_write_overwrites_them",
        &[],
    ) else {
        return;
    };
    let linked = link_all(
        device.slang_session(),
        "vertex_write",
        SOURCE,
        &["vertexMain", "fragmentMain"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .expect("slang-rhi creates the render pipeline");
    let target = target(&device);
    assert_overwritten(&device, 16, |encoder, buffer| {
        let desc = RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4]));
        encoder
            .render_pass(&desc, |pass| {
                pass.bind_pipeline(&pipeline, |root| set_buffer(root, "values", buffer))?;
                pass.draw(3, 1)
            })
            .expect("the pass records");
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_draw_needs_its_handles_when_only_its_fragment_shader_reads_the_heap() {
    const SOURCE: &str = r#"
uniform DescriptorHandle<StructuredBuffer<float>> colour;

[shader("vertex")]
float4 vertexMain(uint id : SV_VertexID) : SV_Position
{
    return float4(float(id / 2) * 4.0 - 1.0, float(id % 2) * 4.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target { return float4(colour[0]); }
"#;
    let Some((device, messages)) = bindless_device(
        "a_draw_needs_its_handles_when_only_its_fragment_shader_reads_the_heap",
        &[],
    ) else {
        return;
    };
    let linked = link_all(
        device.slang_session(),
        "fragment_read",
        SOURCE,
        &["vertexMain", "fragmentMain"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .expect("slang-rhi creates the render pipeline");
    let mut table = table(&device);
    let handle = table
        .add_buffer(&one_value(&device, 1.0))
        .expect("the buffer joins the table");
    let target = target(&device);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        let desc = RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4]));
        invalid(
            encoder.render_pass(&desc, |pass| {
                pass.bind_pipeline(&pipeline, |_root| slang_rhi::Result::Ok(()))
            }),
            Operation::BindRenderPipeline,
            "the parameter `colour` is not set",
        );
        encoder
            .render_pass(&desc, |pass| {
                pass.bind_pipeline(&pipeline, |root| set_handle(root, "colour", &handle))?;
                pass.draw(3, 1)
            })
            .expect("the pass records");
    });
    let mut texels = [0; 4 * 4 * 4];
    device
        .read_texture(&target, &mut texels)
        .expect("the target reads back");
    assert!(texels.iter().all(|byte| *byte == 255), "{texels:?}");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_ray_tracing_pass_that_binds_a_buffer_of_handles_as_read_write_overwrites_them() {
    let Some((device, messages)) = bindless_device(
        "a_ray_tracing_pass_that_binds_a_buffer_of_handles_as_read_write_overwrites_them",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    let linked = link_all(
        device.slang_session(),
        "trace_write",
        TRACE_WRITE,
        &["rayGen", "hit"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let groups = [HitGroupDesc::new("group").with_closest_hit("hit")];
    let sizes = RayTracingSizes {
        max_payload_size: 4,
        max_attribute_size: 8,
    };
    let pipeline = device
        .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&groups, sizes))
        .expect("slang-rhi creates the ray tracing pipeline");
    let shaders = device
        .create_shader_table(&program, &ShaderTableDesc::new(&["rayGen"]))
        .expect("slang-rhi creates the shader table");
    assert_overwritten(&device, 16, |encoder, buffer| {
        record_rays(encoder, (&pipeline, &shaders, 0), [1, 1, 1], |root| {
            set_buffer(root, "values", buffer)
        });
    });
    assert_eq!(messages.errors(), []);
}

/// A buffer of two equal handles with the kernel that reads through the second
/// one.
struct Gather {
    kernel: ComputePipeline,
    table: ResourceTable,
    handle: DescriptorHandle,
    handles: Buffer,
    places: Buffer,
    results: Buffer,
}

impl Gather {
    fn new(device: &Device) -> Self {
        let mut table = table(device);
        let handle = table
            .add_buffer(&one_value(device, 5.0))
            .expect("the buffer joins the table");
        Self {
            kernel: pipeline(device, "gather", GATHER),
            table,
            handle,
            handles: full_of(device, handle, 16),
            places: uints(device, [1, 0]),
            results: float_buffer(device, &[-1.0]),
        }
    }

    fn bind(&self, encoder: &mut CommandEncoder) -> slang_rhi::Result<()> {
        encoder.attach_resource_table(&self.table)?;
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&self.kernel, |root| {
                set_buffer(root, "buffers", &self.handles)?;
                set_buffer(root, "places", &self.places)?;
                set_buffer(root, "results", &self.results)
            })?;
            pass.dispatch([1, 1, 1])
        })
    }
}

#[test]
fn a_kernel_that_uses_the_heap_overwrites_the_handles_of_each_read_write_entry() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_that_uses_the_heap_overwrites_the_handles_of_each_read_write_entry",
        &[],
    ) else {
        return;
    };
    let gather = Gather::new(&device);
    let mut written = table(&device);
    let entry = written
        .add_read_write_buffer(&gather.handles)
        .expect("the buffer joins the table");
    let queue = queue(&device);
    let bind = |encoder: &mut CommandEncoder| gather.bind(encoder).expect("the handles are known");

    let plain = pipeline(&device, "write", WRITE);
    let numbers = float_buffer(&device, &[0.0; 4]);
    submit(&queue, |encoder| {
        encoder
            .attach_resource_table(&written)
            .expect("the table attaches");
        record_run(encoder, &plain, [1, 1, 1], |root| {
            set_buffer(root, "values", &numbers)
        });
    });
    submit(&queue, bind);
    assert_eq!(read(&device, &gather.results), [5.0]);

    let before = record(&queue, bind);
    let kernel = pipeline(&device, "write_handle", WRITE_HANDLE);
    submit(&queue, |encoder| {
        encoder
            .attach_resource_table(&written)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_handle(root, "values", &entry)
        });
    });
    invalid(queue.submit([before]), Operation::Submit, UNKNOWN);
    submit(&queue, |encoder| {
        invalid(gather.bind(encoder), Operation::SetBuffer, UNKNOWN);
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_submission_refuses_a_bind_of_handles_that_an_earlier_command_buffer_can_write() {
    let Some((device, messages)) = bindless_device(
        "a_submission_refuses_a_bind_of_handles_that_an_earlier_command_buffer_can_write",
        &[],
    ) else {
        return;
    };
    let gather = Gather::new(&device);
    let queue = queue(&device);
    let kernel = pipeline(&device, "write", WRITE);
    let [refused, early, late] = [(); 3].map(|()| {
        record(&queue, |encoder| {
            gather.bind(encoder).expect("the handles are known");
        })
    });
    let [first, second] = [(); 2].map(|()| {
        record(&queue, |encoder| {
            record_run(encoder, &kernel, [1, 1, 1], |root| {
                set_buffer(root, "values", &gather.handles)
            });
        })
    });
    invalid(queue.submit([first, refused]), Operation::Submit, UNKNOWN);
    queue
        .submit([early, second])
        .expect("the reader runs before the writer");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(read(&device, &gather.results), [5.0]);
    invalid(queue.submit([late]), Operation::Submit, UNKNOWN);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_bind_that_fails_leaves_the_records_of_its_buffers_as_they_were() {
    let Some((device, messages)) = bindless_device(
        "a_bind_that_fails_leaves_the_records_of_its_buffers_as_they_were",
        &[],
    ) else {
        return;
    };
    let gather = Gather::new(&device);
    let queue = queue(&device);
    let write = pipeline(&device, "write", WRITE);
    let replaced = full_of(&device, gather.handle, 16);
    let commands = record(&queue, |encoder| {
        encoder
            .attach_resource_table(&gather.table)
            .expect("the table attaches");
        invalid(
            encoder.compute_pass(|pass| {
                pass.bind_pipeline(&gather.kernel, |root| {
                    set_buffer(root, "buffers", &replaced)
                })
            }),
            Operation::BindComputePipeline,
            "is not set",
        );
        record_run(encoder, &gather.kernel, [1, 1, 1], |root| {
            set_buffer(root, "buffers", &replaced)?;
            set_buffer(root, "buffers", &gather.handles)?;
            set_buffer(root, "places", &gather.places)?;
            set_buffer(root, "results", &gather.results)
        });
        let failed = encoder.compute_pass(|pass| {
            pass.bind_pipeline(&write, |root| {
                set_buffer(root, "values", &gather.handles)?;
                set_buffer(root, "missing", &gather.handles)
            })
        });
        assert!(failed.is_err());
        gather.bind(encoder).expect("the handles are still known");
    });
    submit(&queue, |encoder| {
        record_run(encoder, &write, [1, 1, 1], |root| {
            set_buffer(root, "values", &replaced)
        });
    });
    queue
        .submit([commands])
        .expect("no successful bind reads the overwritten handles");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(read(&device, &gather.results), [5.0]);
    assert_eq!(messages.errors(), []);
}

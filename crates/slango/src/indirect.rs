use crate::layout::Scalar;
use crate::marshal::{
    BufferElement, BufferElementType, Element, SealedBufferElement, SealedElement,
};

/// The arguments of an indirect dispatch, which the GPU reads from a
/// [`Buffer`](crate::Buffer) when the dispatch runs.
///
/// A kernel can write them, so that the GPU decides how much work a later
/// dispatch does. The kernel declares a structure of its own with three `uint`
/// fields, for the thread groups along x, y, and z, and a buffer of this type
/// binds to it.
///
/// The indirect dispatches exist with the feature `rhi` only.
///
/// # Examples
///
/// This example creates a buffer with the arguments of one dispatch. It is
/// compiled but not run:
///
/// ```no_run
/// use slango::{Buffer, Device, DispatchArguments, Result};
///
/// fn arguments(device: &Device) -> Result<Buffer<DispatchArguments>> {
///     let arguments = DispatchArguments {
///         thread_groups: [8, 4, 1],
///     };
///     Buffer::from_slice(device, &[arguments])
/// }
/// # let _ = arguments;
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the arguments with a struct literal, and the graphics APIs fix their fields"
)]
pub struct DispatchArguments {
    /// The number of thread groups along the x, y, and z axes.
    pub thread_groups: [u32; 3],
}

/// The arguments of an indirect draw without indices, which the GPU reads from
/// a [`Buffer`](crate::Buffer) when the draw runs.
///
/// A kernel that writes them declares a structure of its own with four `uint`
/// fields in the order of the fields here.
///
/// The indirect draws exist with the feature `rhi` only.
///
/// # Examples
///
/// This example gives the arguments of one triangle:
///
/// ```
/// use slango::DrawArguments;
///
/// let arguments = DrawArguments {
///     vertex_count_per_instance: 3,
///     instance_count: 1,
///     ..DrawArguments::default()
/// };
/// assert_eq!(arguments.start_vertex_location, 0);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the arguments with a struct literal, and the graphics APIs fix their fields"
)]
pub struct DrawArguments {
    /// The number of vertices of each instance.
    pub vertex_count_per_instance: u32,
    /// The number of instances.
    pub instance_count: u32,
    /// The first vertex of each instance in the vertex buffers.
    pub start_vertex_location: u32,
    /// The first instance, which has to be 0.
    pub start_instance_location: u32,
}

/// The arguments of an indirect draw with indices, which the GPU reads from a
/// [`Buffer`](crate::Buffer) when the draw runs.
///
/// A kernel that writes them declares a structure of its own with five fields
/// in the order of the fields here, of which the fourth is an `int` and the
/// others are `uint`.
///
/// The indirect draws exist with the feature `rhi` only.
///
/// # Examples
///
/// This example gives the arguments of a square of two triangles:
///
/// ```
/// use slango::DrawIndexedArguments;
///
/// let arguments = DrawIndexedArguments {
///     index_count_per_instance: 6,
///     instance_count: 1,
///     ..DrawIndexedArguments::default()
/// };
/// assert_eq!(arguments.base_vertex_location, 0);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the arguments with a struct literal, and the graphics APIs fix their fields"
)]
pub struct DrawIndexedArguments {
    /// The number of indices of each instance.
    pub index_count_per_instance: u32,
    /// The number of instances.
    pub instance_count: u32,
    /// The first index of each instance in the index buffer.
    pub start_index_location: u32,
    /// The value that the GPU adds to each index.
    pub base_vertex_location: i32,
    /// The first instance, which has to be 0.
    pub start_instance_location: u32,
}

/// Returns the `N` words of 32 bits that `bytes` holds, or `None` when it has
/// another length.
fn words<const N: usize>(bytes: &[u8]) -> Option<[[u8; 4]; N]> {
    let (words, []) = bytes.as_chunks::<4>() else {
        return None;
    };
    words.try_into().ok()
}

impl SealedBufferElement for DispatchArguments {
    const STRIDE: usize = 12;

    fn element_type() -> BufferElementType {
        BufferElementType::Arguments {
            name: "DispatchArguments",
            scalars: &[Scalar::Uint32; 3],
        }
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend(
            self.thread_groups
                .iter()
                .flat_map(|count| count.to_le_bytes()),
        );
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self {
            thread_groups: words(bytes)?.map(u32::from_le_bytes),
        })
    }
}

impl BufferElement for DispatchArguments {}

impl SealedElement for DispatchArguments {}

impl Element for DispatchArguments {}

impl SealedBufferElement for DrawArguments {
    const STRIDE: usize = 16;

    fn element_type() -> BufferElementType {
        BufferElementType::Arguments {
            name: "DrawArguments",
            scalars: &[Scalar::Uint32; 4],
        }
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.vertex_count_per_instance.to_le_bytes());
        out.extend_from_slice(&self.instance_count.to_le_bytes());
        out.extend_from_slice(&self.start_vertex_location.to_le_bytes());
        out.extend_from_slice(&self.start_instance_location.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        let [vertices, instances, start_vertex, start_instance] = words(bytes)?;
        Some(Self {
            vertex_count_per_instance: u32::from_le_bytes(vertices),
            instance_count: u32::from_le_bytes(instances),
            start_vertex_location: u32::from_le_bytes(start_vertex),
            start_instance_location: u32::from_le_bytes(start_instance),
        })
    }
}

impl BufferElement for DrawArguments {}

impl SealedElement for DrawArguments {}

impl Element for DrawArguments {}

impl SealedBufferElement for DrawIndexedArguments {
    const STRIDE: usize = 20;

    fn element_type() -> BufferElementType {
        BufferElementType::Arguments {
            name: "DrawIndexedArguments",
            scalars: &[
                Scalar::Uint32,
                Scalar::Uint32,
                Scalar::Uint32,
                Scalar::Int32,
                Scalar::Uint32,
            ],
        }
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.index_count_per_instance.to_le_bytes());
        out.extend_from_slice(&self.instance_count.to_le_bytes());
        out.extend_from_slice(&self.start_index_location.to_le_bytes());
        out.extend_from_slice(&self.base_vertex_location.to_le_bytes());
        out.extend_from_slice(&self.start_instance_location.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        let [indices, instances, start_index, base_vertex, start_instance] = words(bytes)?;
        Some(Self {
            index_count_per_instance: u32::from_le_bytes(indices),
            instance_count: u32::from_le_bytes(instances),
            start_index_location: u32::from_le_bytes(start_index),
            base_vertex_location: i32::from_le_bytes(base_vertex),
            start_instance_location: u32::from_le_bytes(start_instance),
        })
    }
}

impl BufferElement for DrawIndexedArguments {}

impl SealedElement for DrawIndexedArguments {}

impl Element for DrawIndexedArguments {}

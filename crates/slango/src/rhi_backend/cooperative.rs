use slang_compiler::reflection::ScalarType;
use slang_compiler::{CooperativeVectorCombination, Diagnostics, Metadata};
use slang_rhi::{
    BufferDesc, BufferUsage, CooperativeVectorComponentType, CooperativeVectorConversionDesc,
    CooperativeVectorMatrixDesc, CooperativeVectorProperties,
};

use super::device::Device;
use super::error::{Call, from_rhi};

use crate::call::Subject;
use crate::cooperative::{
    CREATE, CooperativeVectorMatrixLayout, CooperativeVectorSupport, LOAD, STORE,
};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{self, Code, KernelLayout, Rejection};
use crate::tensor::{Tensor, kernel_uint};

const CLEAR: &str = "clear a cooperative vector matrix";

/// The size in bytes of an element of a `Tensor<f32>`.
const FLOAT_SIZE: u64 = 4;

/// The multiple in bytes of the size of an upload.
const UPLOAD_ALIGNMENT: u64 = 4;

/// What the messages call the two features of a device.
const VECTORS: &str = "the feature CooperativeVector of slang-rhi";
const TRAINING: &str = "the training feature of cooperative vectors";

/// The buffer of slang-rhi that holds a [`crate::CooperativeVectorMatrix`].
#[derive(Debug)]
pub(crate) struct CooperativeVectorMatrix {
    buffer: slang_rhi::Buffer,
    /// The bytes of the matrix with every element 0, whose layout only the
    /// driver knows.
    zeros: Vec<u8>,
    rows: u32,
    columns: u32,
    desc: CooperativeVectorMatrixDesc,
}

impl CooperativeVectorMatrix {
    /// Creates a matrix of `half` elements, all 0, in the layout `layout`, or
    /// fails with [`ErrorKind::Unsupported`] on a device that does not offer
    /// what the layout is for.
    pub(crate) fn zeroed(
        device: &Device,
        [rows, columns]: [u32; 2],
        layout: CooperativeVectorMatrixLayout,
    ) -> Result<Self> {
        check_layout(device, layout)?;
        let half = CooperativeVectorComponentType::Float16;
        let desc = CooperativeVectorMatrixDesc::new(rows, columns, half, rhi_layout(layout));
        let plain = CooperativeVectorMatrixDesc::new(
            rows,
            columns,
            half,
            slang_rhi::CooperativeVectorMatrixLayout::RowMajor,
        );
        let failed = |error| from_rhi(CREATE, Call::Other, error);
        let rhi = device.rhi_device();
        let size = rhi
            .cooperative_vector_matrix_size(&desc)
            .map_err(failed)?
            .next_multiple_of(UPLOAD_ALIGNMENT);
        let mut zeros = zero_bytes(size)?;
        let source = zero_bytes(rhi.cooperative_vector_matrix_size(&plain).map_err(failed)?)?;
        rhi.convert_cooperative_vector_matrix(
            &mut zeros,
            &source,
            &CooperativeVectorConversionDesc {
                destination: desc,
                source: plain,
            },
        )
        .map_err(failed)?;
        let usages = BufferUsage::SHADER_RESOURCE
            | BufferUsage::UNORDERED_ACCESS
            | BufferUsage::COPY_SOURCE
            | BufferUsage::COPY_DESTINATION;
        let buffer = rhi
            .create_buffer(&BufferDesc::new(size, usages), Some(&zeros))
            .map_err(failed)?;
        Ok(Self {
            buffer,
            zeros,
            rows,
            columns,
            desc,
        })
    }

    /// Sets every element of the matrix to 0.
    pub(crate) fn clear(&self, device: &Device) -> Result<()> {
        device.submit(CLEAR, Call::Other, |encoder| {
            encoder.upload_buffer(&self.buffer, 0, &self.zeros)
        })
    }

    /// Replaces the elements of the matrix by those of `source`, a
    /// contiguous tensor of its shape.
    pub(crate) fn load(&self, device: &Device, source: &Tensor<f32>) -> Result<()> {
        let Some(buffer) = source.buffer().backend().rhi_buffer() else {
            return Err(empty(LOAD));
        };
        device.submit(LOAD, Call::Other, |encoder| {
            encoder.convert_cooperative_vector_matrices(
                &self.buffer,
                buffer,
                &[CooperativeVectorConversionDesc {
                    destination: self.desc,
                    source: tensor_desc(source, self.rows, self.columns),
                }],
            )
        })
    }

    /// Replaces the elements of `target`, a contiguous tensor of the shape
    /// of the matrix, by those of the matrix.
    pub(crate) fn store(&self, device: &Device, target: &Tensor<f32>) -> Result<()> {
        let Some(buffer) = target.buffer().backend().rhi_buffer() else {
            return Err(empty(STORE));
        };
        device.submit(STORE, Call::Other, |encoder| {
            encoder.convert_cooperative_vector_matrices(
                buffer,
                &self.buffer,
                &[CooperativeVectorConversionDesc {
                    destination: tensor_desc(target, self.rows, self.columns),
                    source: self.desc,
                }],
            )
        })
    }

    pub(super) fn rhi_buffer(&self) -> &slang_rhi::Buffer {
        &self.buffer
    }
}

impl Device {
    /// Returns which parts of cooperative vectors the device offers.
    pub(crate) fn cooperative_vector_support(&self) -> CooperativeVectorSupport {
        let info = self.info();
        CooperativeVectorSupport::new(
            info.cooperative_vectors(),
            info.cooperative_vector_training(),
        )
    }
}

/// Returns the error of `operation` for a tensor without a buffer, which no
/// tensor of the shape of a matrix is.
fn empty(operation: &'static str) -> Error {
    Error::new(ErrorKind::Backend, operation)
        .with_detail("the tensor holds no buffer of slang-rhi".to_owned())
}

/// Returns `size` zero bytes.
fn zero_bytes(size: u64) -> Result<Vec<u8>> {
    let size = usize::try_from(size).map_err(|error| {
        Error::new(ErrorKind::Backend, CREATE)
            .with_detail(format!("{size} bytes do not fit in the memory of the host"))
            .with_source(error)
    })?;
    Ok(vec![0; size])
}

/// Returns the description of the elements of `tensor`, a contiguous matrix
/// whose shape is that of a cooperative vector matrix.
fn tensor_desc(tensor: &Tensor<f32>, rows: u32, columns: u32) -> CooperativeVectorMatrixDesc {
    CooperativeVectorMatrixDesc::new(
        rows,
        columns,
        CooperativeVectorComponentType::Float32,
        slang_rhi::CooperativeVectorMatrixLayout::RowMajor,
    )
    .with_offset(u64::from(kernel_uint(tensor.offset())) * FLOAT_SIZE)
}

fn rhi_layout(layout: CooperativeVectorMatrixLayout) -> slang_rhi::CooperativeVectorMatrixLayout {
    match layout {
        CooperativeVectorMatrixLayout::Inferencing => {
            slang_rhi::CooperativeVectorMatrixLayout::InferencingOptimal
        }
        CooperativeVectorMatrixLayout::Training => {
            slang_rhi::CooperativeVectorMatrixLayout::TrainingOptimal
        }
    }
}

/// Fails with [`ErrorKind::Unsupported`] when `device` offers no cooperative
/// vectors, or no training with them for a matrix that a kernel accumulates
/// into.
fn check_layout(device: &Device, layout: CooperativeVectorMatrixLayout) -> Result<()> {
    let trains = layout == CooperativeVectorMatrixLayout::Training;
    let Some(missing) = missing_feature(device.cooperative_vector_support(), trains) else {
        return Ok(());
    };
    Err(
        Error::new(ErrorKind::Unsupported, CREATE).with_detail(format!(
            "the layout {layout:?} needs {missing}, and the device on {} lacks it",
            device.adapter_name()
        )),
    )
}

/// Returns the feature that a device with `support` lacks for cooperative
/// vectors, and for training with them when `trains` is true, or `None` when
/// it offers what they need.
fn missing_feature(support: CooperativeVectorSupport, trains: bool) -> Option<&'static str> {
    if !support.inferencing() {
        Some(VECTORS)
    } else if trains && !support.training() {
        Some(TRAINING)
    } else {
        None
    }
}

/// Returns what a kernel does that a device with `support` lacks a feature
/// for, with the feature, or `None` when the device offers every feature.
/// `uses` is what the kernel does with cooperative vectors, and `trains`
/// tells whether it also accumulates into a matrix.
fn unsupported_use(support: CooperativeVectorSupport, uses: &str, trains: bool) -> Option<String> {
    let feature = missing_feature(support, trains)?;
    let what = if support.inferencing() {
        "accumulates into a cooperative vector matrix"
    } else {
        uses
    };
    Some(format!("{what}, which needs {feature}"))
}

/// The types of a product of a matrix and a cooperative vector, as the
/// device lists them or as the code of a kernel uses them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Product {
    input: CooperativeVectorComponentType,
    interpretation: CooperativeVectorComponentType,
    matrix: CooperativeVectorComponentType,
    /// The type of the bias, or `None` for a product without one.
    bias: Option<CooperativeVectorComponentType>,
    result: CooperativeVectorComponentType,
    transpose: bool,
}

impl Product {
    pub(super) fn listed(entry: CooperativeVectorProperties) -> Self {
        Self {
            input: entry.input_type,
            interpretation: entry.input_interpretation,
            matrix: entry.matrix_interpretation,
            bias: Some(entry.bias_interpretation),
            result: entry.result_type,
            transpose: entry.transpose,
        }
    }

    /// Returns the types of `combination`, or `None` when one of them has no
    /// counterpart in slang-rhi, so that no device lists it.
    fn used(combination: &CooperativeVectorCombination) -> Option<Self> {
        let bias = match combination.bias_interpretation {
            ScalarType::None => None,
            bias => Some(component_type(bias)?),
        };
        Some(Self {
            input: component_type(combination.input_type)?,
            interpretation: interpretation(
                combination.input_interpretation,
                combination.input_packing_factor,
            )?,
            matrix: component_type(combination.matrix_interpretation)?,
            bias,
            result: component_type(combination.result_type)?,
            transpose: combination.transpose,
        })
    }

    /// Returns whether a device that lists `entry` runs the product.
    fn runs_as(self, entry: Self) -> bool {
        self.input == entry.input
            && self.interpretation == entry.interpretation
            && self.matrix == entry.matrix
            && (self.bias.is_none() || self.bias == entry.bias)
            && self.result == entry.result
            && (entry.transpose || !self.transpose)
    }
}

/// Returns the component type of slang-rhi of the same type as `scalar`.
fn component_type(scalar: ScalarType) -> Option<CooperativeVectorComponentType> {
    use CooperativeVectorComponentType as Component;
    match scalar {
        ScalarType::Float16 => Some(Component::Float16),
        ScalarType::Float32 => Some(Component::Float32),
        ScalarType::Float64 => Some(Component::Float64),
        ScalarType::Int8 => Some(Component::Sint8),
        ScalarType::Int16 => Some(Component::Sint16),
        ScalarType::Int32 => Some(Component::Sint32),
        ScalarType::Int64 => Some(Component::Sint64),
        ScalarType::Uint8 => Some(Component::Uint8),
        ScalarType::Uint16 => Some(Component::Uint16),
        ScalarType::Uint32 => Some(Component::Uint32),
        ScalarType::Uint64 => Some(Component::Uint64),
        ScalarType::FloatE4m3 => Some(Component::FloatE4M3),
        ScalarType::FloatE5m2 => Some(Component::FloatE5M2),
        _ => None,
    }
}

/// Returns the type as which a product reads an input of `scalar`, of which
/// each component of the vector holds `packing`.
fn interpretation(scalar: ScalarType, packing: u32) -> Option<CooperativeVectorComponentType> {
    match (scalar, packing) {
        (_, ..=1) => component_type(scalar),
        (ScalarType::Int8, _) => Some(CooperativeVectorComponentType::Sint8Packed),
        (ScalarType::Uint8, _) => Some(CooperativeVectorComponentType::Uint8Packed),
        _ => None,
    }
}

/// Returns the rejection of `subject`, a kernel of `layout` that uses cooperative
/// vectors in a way that `device` does not offer, before any call into
/// slang-rhi creates it, or `None` for a kernel that the device can run.
/// `code` is that of the kernel, when the load generated it.
pub(super) fn rejection(
    device: &Device,
    subject: Subject<'_>,
    layout: &KernelLayout,
    code: Option<&Code>,
) -> Result<Option<Rejection>> {
    let vectors = code.is_some_and(|code| code.cooperative_vectors);
    let metadata = code.map(|code| &code.metadata);
    let Some(uses) = layout::cooperative_use(&layout.bindings, vectors) else {
        return Ok(None);
    };
    let adapter = device.adapter_name();
    let support = device.cooperative_vector_support();
    let problem = if let Some(what) = unsupported_use(support, &uses, trains(metadata)?) {
        format!("{what}, and the device on {adapter} lacks it")
    } else if let Some(product) = unlisted(device, metadata)? {
        format!("{product}, and the device on {adapter} lists no such product")
    } else {
        return Ok(None);
    };
    Ok(Some(Rejection {
        kind: ErrorKind::Unsupported,
        detail: format!("{subject} {problem}"),
        diagnostics: Diagnostics::default(),
    }))
}

/// Returns whether the code of `metadata` accumulates into a matrix.
fn trains(metadata: Option<&Metadata>) -> Result<bool> {
    let Some(types) = metadata.and_then(Metadata::cooperative_types) else {
        return Ok(false);
    };
    let vectors = types.vector_types().map_err(Error::compile)?;
    Ok(vectors.iter().any(|ty| ty.used_for_training_op))
}

/// Returns what the first product in the code of `metadata` that the device
/// does not list does, or `None` when it lists every one.
fn unlisted(device: &Device, metadata: Option<&Metadata>) -> Result<Option<String>> {
    let Some(types) = metadata.and_then(Metadata::cooperative_types) else {
        return Ok(None);
    };
    let combinations = types.vector_combinations().map_err(Error::compile)?;
    if combinations.is_empty() {
        return Ok(None);
    }
    let listed = device.cooperative_products()?;
    let missing = combinations.iter().find(|combination| {
        !Product::used(combination)
            .is_some_and(|product| listed.iter().any(|entry| product.runs_as(*entry)))
    });
    Ok(missing.map(describe))
}

/// Returns what a kernel with the product `combination` does.
fn describe(combination: &CooperativeVectorCombination) -> String {
    let bias = match combination.bias_interpretation {
        ScalarType::None => String::new(),
        bias => format!(", adds a bias of {bias:?}"),
    };
    format!(
        "multiplies a {}matrix of {:?} with a cooperative vector of {:?} read as {}{bias} and returns {:?}",
        if combination.transpose {
            "transposed "
        } else {
            ""
        },
        combination.matrix_interpretation,
        combination.input_type,
        input_reading(
            combination.input_interpretation,
            combination.input_packing_factor
        ),
        combination.result_type
    )
}

/// Returns how a message names the type `scalar` as which a product reads an
/// input, of which each component of the vector holds `packing`, so that a
/// packed input reads differently from one that is not.
fn input_reading(scalar: ScalarType, packing: u32) -> String {
    match packing {
        ..=1 => format!("{scalar:?}"),
        _ => format!("{scalar:?} packed {packing} to a component"),
    }
}

#[cfg(test)]
mod tests;

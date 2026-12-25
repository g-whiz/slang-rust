use std::ptr::NonNull;

use slang_rhi_sys::{Feature, IDevice};

use crate::device::Device;
use crate::error::{self, Operation, Result};
use crate::guard;

/// The type of the components of a cooperative matrix.
///
/// The enumeration is non-exhaustive, so a later version can add types, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Device::supports_cooperative_matrix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CooperativeMatrixComponentType {
    /// A 16-bit floating-point number, `half` in Slang.
    Float16,
    /// A 32-bit floating-point number, `float` in Slang.
    Float32,
    /// A 16-bit floating-point number with the 8 bits of exponent of a 32-bit
    /// one and 7 bits of mantissa, `BFloat16` in Slang.
    Bfloat16,
    /// An 8-bit floating-point number with 4 bits of exponent and 3 bits of
    /// mantissa, `FloatE4M3` in Slang.
    FloatE4M3,
    /// An 8-bit floating-point number with 5 bits of exponent and 2 bits of
    /// mantissa, `FloatE5M2` in Slang.
    FloatE5M2,
    /// An 8-bit signed integer, `int8_t` in Slang.
    Int8,
    /// An 8-bit unsigned integer, `uint8_t` in Slang.
    Uint8,
    /// A 16-bit signed integer, `int16_t` in Slang.
    Int16,
    /// A 16-bit unsigned integer, `uint16_t` in Slang.
    Uint16,
    /// A 32-bit signed integer, `int` in Slang.
    Int32,
    /// A 32-bit unsigned integer, `uint` in Slang.
    Uint32,
}

impl CooperativeMatrixComponentType {
    fn to_raw(self) -> slang_rhi_sys::CooperativeMatrixComponentType {
        match self {
            Self::Float16 => slang_rhi_sys::CooperativeMatrixComponentType::Float16,
            Self::Float32 => slang_rhi_sys::CooperativeMatrixComponentType::Float32,
            Self::Bfloat16 => slang_rhi_sys::CooperativeMatrixComponentType::Bfloat16,
            Self::FloatE4M3 => slang_rhi_sys::CooperativeMatrixComponentType::FloatE4M3,
            Self::FloatE5M2 => slang_rhi_sys::CooperativeMatrixComponentType::FloatE5M2,
            Self::Int8 => slang_rhi_sys::CooperativeMatrixComponentType::Int8,
            Self::Uint8 => slang_rhi_sys::CooperativeMatrixComponentType::Uint8,
            Self::Int16 => slang_rhi_sys::CooperativeMatrixComponentType::Int16,
            Self::Uint16 => slang_rhi_sys::CooperativeMatrixComponentType::Uint16,
            Self::Int32 => slang_rhi_sys::CooperativeMatrixComponentType::Int32,
            Self::Uint32 => slang_rhi_sys::CooperativeMatrixComponentType::Uint32,
        }
    }
}

/// The threads of a compute shader that hold one cooperative matrix together.
///
/// Each variant has the name of the case of `MemoryScope` that a Slang shader
/// passes to the type `CoopMat`. The enumeration is non-exhaustive, so a later
/// version can add scopes, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Device::supports_cooperative_matrix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CooperativeMatrixScope {
    /// The threads of one subgroup, the group of threads that the device runs
    /// in lockstep, which Slang calls a wave.
    Subgroup,
    /// The threads of one thread group, which a shader uses only on a device
    /// whose [`CooperativeMatrixSupport::workgroup_scope`] is true.
    Workgroup,
}

impl CooperativeMatrixScope {
    fn to_raw(self) -> slang_rhi_sys::CooperativeMatrixScope {
        match self {
            Self::Subgroup => slang_rhi_sys::CooperativeMatrixScope::Subgroup,
            Self::Workgroup => slang_rhi_sys::CooperativeMatrixScope::Workgroup,
        }
    }
}

/// The description of one product of cooperative matrices, `A * B + C`, which
/// a shader computes with `coopMatMulAdd` of Slang.
///
/// `A` has `m` rows and `k` columns, `B` has `k` rows and `n` columns, and `C`
/// and the result have `m` rows and `n` columns. The scope is
/// [`CooperativeMatrixScope::Subgroup`] by default.
///
/// # Examples
///
/// This example describes the product of two matrices of 8-bit integers whose
/// sums are 32-bit integers:
///
/// ```
/// use slang_rhi::{CooperativeMatrixComponentType, CooperativeMatrixDesc};
///
/// let product = CooperativeMatrixDesc::new(16, 16, 32, CooperativeMatrixComponentType::Int8)
///     .with_c_type(CooperativeMatrixComponentType::Int32)
///     .with_result_type(CooperativeMatrixComponentType::Int32);
/// # let _ = product;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CooperativeMatrixDesc {
    m: u32,
    n: u32,
    k: u32,
    a_type: CooperativeMatrixComponentType,
    b_type: CooperativeMatrixComponentType,
    c_type: CooperativeMatrixComponentType,
    result_type: CooperativeMatrixComponentType,
    scope: CooperativeMatrixScope,
}

impl CooperativeMatrixDesc {
    /// Creates the description of a product with `m` rows and `n` columns,
    /// whose factors share the dimension `k`, and whose four matrices have
    /// components of the type `component_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixDesc`].
    #[must_use]
    pub fn new(m: u32, n: u32, k: u32, component_type: CooperativeMatrixComponentType) -> Self {
        Self {
            m,
            n,
            k,
            a_type: component_type,
            b_type: component_type,
            c_type: component_type,
            result_type: component_type,
            scope: CooperativeMatrixScope::Subgroup,
        }
    }

    /// Returns a copy whose left factor `A` has components of the type
    /// `component_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixDesc`].
    #[must_use]
    pub fn with_a_type(self, component_type: CooperativeMatrixComponentType) -> Self {
        Self {
            a_type: component_type,
            ..self
        }
    }

    /// Returns a copy whose right factor `B` has components of the type
    /// `component_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixDesc`].
    #[must_use]
    pub fn with_b_type(self, component_type: CooperativeMatrixComponentType) -> Self {
        Self {
            b_type: component_type,
            ..self
        }
    }

    /// Returns a copy whose summand `C` has components of the type
    /// `component_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixDesc`].
    #[must_use]
    pub fn with_c_type(self, component_type: CooperativeMatrixComponentType) -> Self {
        Self {
            c_type: component_type,
            ..self
        }
    }

    /// Returns a copy whose result has components of the type
    /// `component_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixDesc`].
    #[must_use]
    pub fn with_result_type(self, component_type: CooperativeMatrixComponentType) -> Self {
        Self {
            result_type: component_type,
            ..self
        }
    }

    /// Returns a copy whose four matrices have the scope `scope`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::supports_cooperative_matrix`].
    #[must_use]
    pub fn with_scope(self, scope: CooperativeMatrixScope) -> Self {
        Self { scope, ..self }
    }

    fn to_raw(self) -> slang_rhi_sys::CooperativeMatrixDesc {
        slang_rhi_sys::CooperativeMatrixDesc {
            m: self.m,
            n: self.n,
            k: self.k,
            aType: self.a_type.to_raw(),
            bType: self.b_type.to_raw(),
            cType: self.c_type.to_raw(),
            resultType: self.result_type.to_raw(),
            scope: self.scope.to_raw(),
        }
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    struct Features: u8 {
        const COOPERATIVE_MATRICES = 1;
        const WORKGROUP_SCOPE = 1 << 1;
        const REDUCTIONS = 1 << 2;
        const CONVERSIONS = 1 << 3;
        const PER_ELEMENT_OPERATIONS = 1 << 4;
        const TENSOR_ADDRESSING = 1 << 5;
        const BLOCK_LOADS = 1 << 6;
    }
}

/// What a device offers of cooperative matrices, matrices whose components
/// the threads of a compute shader hold and multiply together.
///
/// [`DeviceInfo::cooperative_matrix_support`](crate::DeviceInfo::cooperative_matrix_support)
/// returns it. Each method answers for one independent feature of the device.
/// The features other than [`CooperativeMatrixSupport::cooperative_matrix`]
/// come from the extension `VK_NV_cooperative_matrix2` of Vulkan, and a device
/// that reports one of them reports that one as well. None of them says which
/// sizes and component types the device multiplies, which
/// [`Device::supports_cooperative_matrix`] does.
///
/// # Examples
///
/// This example needs a GPU driver at run time, so it is compiled but not run:
///
/// ```no_run
/// use slang_rhi::slang_compiler::GlobalSession;
/// use slang_rhi::{Device, DeviceDesc};
///
/// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
/// let support = device.info().cooperative_matrix_support();
/// println!("cooperative matrices: {}", support.cooperative_matrix());
/// println!("of a whole thread group: {}", support.workgroup_scope());
/// println!("their reductions: {}", support.reductions());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CooperativeMatrixSupport {
    features: Features,
}

impl CooperativeMatrixSupport {
    /// Reads the support from `has_feature`, which says whether slang-rhi
    /// reports a feature of the device.
    pub(crate) fn read(has_feature: impl Fn(Feature) -> bool) -> Self {
        let features = [
            (Feature::CooperativeMatrix, Features::COOPERATIVE_MATRICES),
            (Feature::CooperativeMatrix2, Features::WORKGROUP_SCOPE),
            (Feature::CooperativeMatrixReductions, Features::REDUCTIONS),
            (Feature::CooperativeMatrixConversions, Features::CONVERSIONS),
            (
                Feature::CooperativeMatrixPerElementOperations,
                Features::PER_ELEMENT_OPERATIONS,
            ),
            (
                Feature::CooperativeMatrixTensorAddressing,
                Features::TENSOR_ADDRESSING,
            ),
            (Feature::CooperativeMatrixBlockLoads, Features::BLOCK_LOADS),
        ]
        .into_iter()
        .filter(|(feature, _)| has_feature(*feature))
        .map(|(_, flag)| flag)
        .collect();
        Self { features }
    }

    /// Returns whether a compute shader can load, store, and multiply
    /// cooperative matrices, which every other feature of this type needs.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn cooperative_matrix(self) -> bool {
        self.features.contains(Features::COOPERATIVE_MATRICES)
    }

    /// Returns whether a cooperative matrix can have the scope
    /// [`CooperativeMatrixScope::Workgroup`].
    ///
    /// slang-rhi calls this feature `CooperativeMatrix2`, but it stands for
    /// this scope only and not for the other features of the extension
    /// `VK_NV_cooperative_matrix2`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn workgroup_scope(self) -> bool {
        self.features.contains(Features::WORKGROUP_SCOPE)
    }

    /// Returns whether a shader can combine the components of the rows, the
    /// columns, or the whole of a cooperative matrix with a function, such as
    /// with `ReduceRow` of Slang.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn reductions(self) -> bool {
        self.features.contains(Features::REDUCTIONS)
    }

    /// Returns whether a shader can convert a cooperative matrix from one use
    /// to another, such as the result of one product to a factor of the next.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn conversions(self) -> bool {
        self.features.contains(Features::CONVERSIONS)
    }

    /// Returns whether a shader can apply a function to each component of a
    /// cooperative matrix, such as with `MapElement` of Slang.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn per_element_operations(self) -> bool {
        self.features.contains(Features::PER_ELEMENT_OPERATIONS)
    }

    /// Returns whether a shader can load and store a cooperative matrix as a
    /// part of a larger tensor, an array of several dimensions that a
    /// `TensorLayout` of Slang describes.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn tensor_addressing(self) -> bool {
        self.features.contains(Features::TENSOR_ADDRESSING)
    }

    /// Returns whether a load of a cooperative matrix from a tensor can decode
    /// blocks of compressed components with a function of the shader.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeMatrixSupport`].
    #[must_use]
    pub fn block_loads(self) -> bool {
        self.features.contains(Features::BLOCK_LOADS)
    }
}

impl Device {
    /// Returns whether the device multiplies cooperative matrices with the
    /// sizes, the component types, and the scope of `desc`.
    ///
    /// Call this before creating a pipeline whose shader computes that
    /// product. A product that the device does not support is not valid use of
    /// Vulkan, and neither this crate nor slang-rhi compares a shader with
    /// the answer. slang-rhi offers no list of the products of a device, so a
    /// program asks for one product at a time. The answer is false, without a
    /// call into slang-rhi, when a size is 0 or when
    /// [`CooperativeMatrixSupport::cooperative_matrix`] is false.
    ///
    /// slang-rhi does not report these conditions of the driver, so an answer
    /// of true does not cover them:
    ///
    /// - Whether the product can saturate, which means that a sum outside the
    ///   range of its type becomes the nearest limit instead of wrapping.
    /// - The largest size of a matrix on a device that supports every multiple
    ///   of some size. The answer can be true for a matrix beyond the largest
    ///   size, which the driver reports in the field
    ///   `cooperativeMatrixFlexibleDimensionsMaxDimension` of the Vulkan
    ///   structure `VkPhysicalDeviceCooperativeMatrix2PropertiesNV`.
    /// - The number of threads of a thread group that a product needs, which
    ///   such a device can require.
    /// - The shader stages that can use cooperative matrices.
    ///
    /// With the scope [`CooperativeMatrixScope::Subgroup`], the first
    /// dimension of the thread group of the shader has to be a multiple of the
    /// number of threads of a subgroup, which this crate does not check
    /// either. A multiple of
    /// [`DeviceInfo::max_wave_size`](crate::DeviceInfo::max_wave_size) always
    /// is one. The code of the shader also has to be SPIR-V 1.6 or later,
    /// which makes the driver fill each subgroup with threads, because slang-rhi
    /// has no option for that.
    ///
    /// # Examples
    ///
    /// This example looks for the size of a square product of 16-bit
    /// floating-point numbers. It needs a GPU driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{
    ///     CooperativeMatrixComponentType, CooperativeMatrixDesc, CooperativeMatrixScope, Device,
    ///     DeviceDesc,
    /// };
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// for size in [8, 16, 32, 64] {
    ///     let half = CooperativeMatrixComponentType::Float16;
    ///     let product = CooperativeMatrixDesc::new(size, size, size, half);
    ///     if device.supports_cooperative_matrix(&product)? {
    ///         println!("a subgroup multiplies matrices of {size} rows and columns");
    ///     }
    ///     let product = product.with_scope(CooperativeMatrixScope::Workgroup);
    ///     if device.supports_cooperative_matrix(&product)? {
    ///         println!("a thread group multiplies matrices of {size} rows and columns");
    ///     }
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the query. A product that
    /// the device does not support is no error.
    ///
    /// # Platform support
    ///
    /// Only a Vulkan device whose driver has the extension
    /// `VK_KHR_cooperative_matrix` supports a product. On every other device,
    /// the answer is false.
    pub fn supports_cooperative_matrix(&self, desc: &CooperativeMatrixDesc) -> Result<bool> {
        let offered = self
            .info()
            .cooperative_matrix_support()
            .cooperative_matrix();
        // SAFETY: the device is live while `self` lives.
        unsafe { is_supported(self.as_non_null(), offered, *desc) }
    }
}

/// Returns whether `device` supports the product `desc`, without a call when
/// a size of it is 0 or when `offered`, whether the device offers cooperative
/// matrices, is false.
///
/// # Safety
///
/// `device` points to a live device. Breaking this is undefined behaviour.
unsafe fn is_supported(
    device: NonNull<IDevice>,
    offered: bool,
    desc: CooperativeMatrixDesc,
) -> Result<bool> {
    if !offered || [desc.m, desc.n, desc.k].contains(&0) {
        return Ok(false);
    }
    let raw = desc.to_raw();
    let mut supported = false;
    let result = guard::call("IDevice::isCooperativeMatrixSupported", || {
        // SAFETY: the caller guarantees the device, `raw` is a live descriptor
        // of values of the header, and `supported` is a live out-pointer.
        unsafe {
            IDevice::isCooperativeMatrixSupported(
                device.as_ptr(),
                &raw const raw,
                &raw mut supported,
            )
        }
    });
    error::check(Operation::IsCooperativeMatrixSupported, result, None)?;
    Ok(supported)
}

#[cfg(test)]
mod tests {
    use slang_compiler_sys::SlangResult;
    use slang_rhi_sys::{
        CooperativeMatrixComponentType as RawComponent, CooperativeMatrixScope as RawScope, Feature,
    };

    use super::{
        CooperativeMatrixComponentType as Component, CooperativeMatrixDesc, CooperativeMatrixScope,
        CooperativeMatrixSupport, is_supported,
    };
    use crate::error::{ErrorKind, Operation};
    use crate::fake::{Event, FakeDevice, Log, NativeProduct};

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_value_types_of_cooperative_matrices_are_send_and_sync() {
        assert_send_sync::<Component>();
        assert_send_sync::<CooperativeMatrixScope>();
        assert_send_sync::<CooperativeMatrixDesc>();
        assert_send_sync::<CooperativeMatrixSupport>();
    }

    #[test]
    fn each_feature_of_slang_rhi_turns_on_its_own_method_only() {
        for (index, feature) in [
            Feature::CooperativeMatrix,
            Feature::CooperativeMatrix2,
            Feature::CooperativeMatrixReductions,
            Feature::CooperativeMatrixConversions,
            Feature::CooperativeMatrixPerElementOperations,
            Feature::CooperativeMatrixTensorAddressing,
            Feature::CooperativeMatrixBlockLoads,
        ]
        .into_iter()
        .enumerate()
        {
            let support = CooperativeMatrixSupport::read(|asked| asked == feature);
            let mut expected = [false; 7];
            expected[index] = true;
            assert_eq!(
                [
                    support.cooperative_matrix(),
                    support.workgroup_scope(),
                    support.reductions(),
                    support.conversions(),
                    support.per_element_operations(),
                    support.tensor_addressing(),
                    support.block_loads(),
                ],
                expected,
                "{feature:?}"
            );
        }
    }

    #[test]
    fn a_query_passes_each_field_of_the_product_and_returns_the_answer() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device", &[]);
        let desc = CooperativeMatrixDesc::new(8, 16, 32, Component::Int8)
            .with_b_type(Component::Uint8)
            .with_c_type(Component::Int32)
            .with_result_type(Component::Uint32)
            .with_scope(CooperativeMatrixScope::Workgroup);
        let product = NativeProduct {
            sizes: [8, 16, 32],
            types: [
                RawComponent::Int8,
                RawComponent::Uint8,
                RawComponent::Int32,
                RawComponent::Uint32,
            ],
            scope: RawScope::Workgroup,
        };
        for answer in [true, false] {
            FakeDevice::answer_products(device, SlangResult::SLANG_OK, answer);
            // SAFETY: the fake device is live.
            let supported = unsafe { is_supported(device, true, desc) };
            assert_eq!(supported.expect("the query succeeds"), answer);
        }
        // SAFETY: the fake device is live, and the test owns its reference.
        unsafe { FakeDevice::release_raw(device) };
        assert_eq!(
            log.events(),
            [
                Event::query_product("device", product),
                Event::query_product("device", product),
                Event::release("device", 0),
                Event::freed("device"),
            ]
        );
    }

    #[test]
    fn a_description_has_one_type_and_the_scope_of_a_subgroup_by_default() {
        for (component, raw) in [
            (Component::Float16, RawComponent::Float16),
            (Component::Float32, RawComponent::Float32),
            (Component::Bfloat16, RawComponent::Bfloat16),
            (Component::FloatE4M3, RawComponent::FloatE4M3),
            (Component::FloatE5M2, RawComponent::FloatE5M2),
            (Component::Int8, RawComponent::Int8),
            (Component::Uint8, RawComponent::Uint8),
            (Component::Int16, RawComponent::Int16),
            (Component::Uint16, RawComponent::Uint16),
            (Component::Int32, RawComponent::Int32),
            (Component::Uint32, RawComponent::Uint32),
        ] {
            let desc = CooperativeMatrixDesc::new(1, 2, 3, component);
            assert_eq!(
                NativeProduct::of(&desc.to_raw()),
                NativeProduct {
                    sizes: [1, 2, 3],
                    types: [raw; 4],
                    scope: RawScope::Subgroup,
                }
            );
            assert_eq!(
                NativeProduct::of(&desc.with_a_type(Component::Int8).to_raw()).types,
                [RawComponent::Int8, raw, raw, raw]
            );
        }
    }

    #[test]
    fn a_size_of_0_or_a_device_without_the_feature_is_no_support_and_makes_no_call() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device", &[]);
        FakeDevice::answer_products(device, SlangResult::SLANG_OK, true);
        for (offered, [m, n, k]) in [
            (true, [0, 8, 8]),
            (true, [8, 0, 8]),
            (true, [8, 8, 0]),
            (false, [8, 8, 8]),
        ] {
            let desc = CooperativeMatrixDesc::new(m, n, k, Component::Float16);
            // SAFETY: the fake device is live.
            let supported = unsafe { is_supported(device, offered, desc) };
            assert!(!supported.expect("no support is no error"));
        }
        assert_eq!(log.events(), []);
        // SAFETY: the fake device is live, and the test owns its reference.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failure_of_the_query_is_an_error_of_its_operation() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device", &[]);
        FakeDevice::answer_products(device, SlangResult::SLANG_FAIL, true);
        let desc = CooperativeMatrixDesc::new(8, 8, 8, Component::Float16);
        // SAFETY: the fake device is live.
        let error = unsafe { is_supported(device, true, desc) }.expect_err("the query fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::IsCooperativeMatrixSupported);
        // SAFETY: the fake device is live, and the test owns its reference.
        unsafe { FakeDevice::release_raw(device) };
    }
}

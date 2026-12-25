bitflags::bitflags! {
    /// Shader stages in which a device can support cooperative vectors, which
    /// a caller combines with `|`.
    ///
    /// A value of this type promises nothing. The unsafe function
    /// [`CooperativeVectorStages::assume_supported`] makes the promise from
    /// it.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::CooperativeVectorStageFlags;
    ///
    /// let stages = CooperativeVectorStageFlags::CLOSEST_HIT | CooperativeVectorStageFlags::MISS;
    /// assert!(stages.contains(CooperativeVectorStageFlags::MISS));
    /// ```
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct CooperativeVectorStageFlags: u32 {
        /// The vertex stage.
        const VERTEX = 1;
        /// The fragment stage.
        const FRAGMENT = 1 << 1;
        /// The ray generation stage of ray tracing.
        const RAY_GENERATION = 1 << 2;
        /// The any-hit stage of ray tracing.
        const ANY_HIT = 1 << 3;
        /// The closest-hit stage of ray tracing.
        const CLOSEST_HIT = 1 << 4;
        /// The miss stage of ray tracing.
        const MISS = 1 << 5;
        /// The intersection stage of ray tracing.
        const INTERSECTION = 1 << 6;
        /// The callable stage of ray tracing.
        const CALLABLE = 1 << 7;
    }
}

/// The shader stages in which the caller promises that a device supports
/// cooperative vectors, vectors that a shader multiplies with a matrix of a
/// buffer in one operation.
///
/// A Vulkan driver supports cooperative vectors in some stages only, and
/// slang-rhi does not report which. A library on top of this crate can
/// therefore refuse a shader that uses them in a stage for which its caller
/// gave no promise. No function of this crate takes the value, because the
/// creation of a pipeline does not read the shader.
///
/// A value with a stage comes only from the unsafe function
/// [`CooperativeVectorStages::assume_supported`]. The default value and
/// [`CooperativeVectorStages::none`] hold no stage.
///
/// # Examples
///
/// See the example of [`CooperativeVectorStages::assume_supported`].
#[derive(Clone, Copy, Debug, Default)]
pub struct CooperativeVectorStages {
    stages: CooperativeVectorStageFlags,
}

impl CooperativeVectorStages {
    /// Returns the value without any stage, which promises nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::CooperativeVectorStages;
    ///
    /// assert!(CooperativeVectorStages::none().stages().is_empty());
    /// ```
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Returns the value with the stages `stages`, in which the caller
    /// promises that the device supports cooperative vectors.
    ///
    /// # Examples
    ///
    /// This example promises two stages of ray tracing:
    ///
    /// ```
    /// use slang_rhi::{CooperativeVectorStageFlags, CooperativeVectorStages};
    ///
    /// let flags = CooperativeVectorStageFlags::CLOSEST_HIT | CooperativeVectorStageFlags::MISS;
    /// // SAFETY: `vulkaninfo` shows both stages for the adapter of the device
    /// // that the program gives the value to.
    /// let stages = unsafe { CooperativeVectorStages::assume_supported(flags) };
    /// assert_eq!(stages.stages(), flags);
    /// ```
    ///
    /// The promise needs an `unsafe` block, so this example does not compile:
    ///
    /// ```compile_fail,E0133
    /// use slang_rhi::{CooperativeVectorStageFlags, CooperativeVectorStages};
    ///
    /// let stages =
    ///     CooperativeVectorStages::assume_supported(CooperativeVectorStageFlags::CLOSEST_HIT);
    /// ```
    ///
    /// # Safety
    ///
    /// The caller promises that the device supports cooperative vectors in
    /// every stage of `stages`: the property
    /// `cooperativeVectorSupportedStages` of
    /// `VkPhysicalDeviceCooperativeVectorPropertiesNV` holds each of them, as
    /// the Vulkan rule
    /// `VUID-RuntimeSpirv-cooperativeVectorSupportedStages-10091` requires.
    /// The promise holds for each device that the value, or a copy of it, is
    /// given to, and another adapter or another driver can support other
    /// stages. Breaking it is undefined behaviour.
    ///
    /// slang-rhi does not report the stages, so nothing checks the promise.
    /// The tool `vulkaninfo` shows the property for each adapter, and a
    /// program reads it with the Vulkan function
    /// `vkGetPhysicalDeviceProperties2`.
    #[must_use]
    pub unsafe fn assume_supported(stages: CooperativeVectorStageFlags) -> Self {
        Self { stages }
    }

    /// Returns the stages that the caller promised.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorStages::assume_supported`].
    #[must_use]
    pub fn stages(self) -> CooperativeVectorStageFlags {
        self.stages
    }
}

#[cfg(test)]
mod tests {
    use super::{CooperativeVectorStageFlags, CooperativeVectorStages};

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_stages_of_cooperative_vectors_are_send_and_sync() {
        assert_send_sync::<CooperativeVectorStageFlags>();
        assert_send_sync::<CooperativeVectorStages>();
    }

    #[test]
    fn no_stage_is_promised_by_default() {
        assert!(CooperativeVectorStages::none().stages().is_empty());
        assert!(CooperativeVectorStages::default().stages().is_empty());
    }

    #[test]
    fn a_promise_holds_exactly_its_stages() {
        for stages in CooperativeVectorStageFlags::all().iter().chain([
            CooperativeVectorStageFlags::empty(),
            CooperativeVectorStageFlags::MISS | CooperativeVectorStageFlags::VERTEX,
            CooperativeVectorStageFlags::all(),
        ]) {
            // SAFETY: the value is given to no device, so the promise covers
            // none.
            let promised = unsafe { CooperativeVectorStages::assume_supported(stages) };
            assert_eq!(promised.stages(), stages);
        }
    }
}

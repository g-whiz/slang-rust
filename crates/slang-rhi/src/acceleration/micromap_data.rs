use std::rc::Rc;

use super::micromap::{MAX_SUBDIVISION_LEVEL, check_linear_base, same_kind};
use super::upload::{index_buffer, private_buffer};
use super::{MicromapTriangle, MicromapUsage, OpacityMicromapFormat, OpacityMicromapSpecialIndex};
use crate::buffer::{Buffer, BufferUsage};
use crate::device::{Device, DeviceType};
use crate::error::{Error, Operation, Result, check_device};
use crate::geometry_feature::GeometryFeature;

/// The largest subdivision level that every Vulkan device with opacity
/// micromaps takes.
const VULKAN_SUBDIVISION_LEVEL: u32 = 3;

/// The largest number of entries of a micromap, so that no entry has the
/// value of a special index, the smallest of which is -4.
const MAX_ENTRIES: u32 = u32::MAX - 3;

/// One entry of a [`MicromapData`]: the opacity values of the micro-triangles
/// into which the entry divides a triangle.
///
/// # Examples
///
/// This example describes an entry whose four micro-triangles alternate
/// between transparent and opaque, and an opaque one without subdivision:
///
/// ```
/// use slang_rhi::{MicromapEntry, OpacityMicromapFormat};
///
/// let alternating = MicromapEntry {
///     subdivision_level: 1,
///     format: OpacityMicromapFormat::TwoState,
///     data: &[0b1010],
/// };
/// let opaque = MicromapEntry {
///     subdivision_level: 0,
///     data: &[1],
///     ..alternating
/// };
/// # let _ = opaque;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the entry with a struct literal, whose field names keep the numbers apart"
)]
pub struct MicromapEntry<'a> {
    /// The subdivision level of the entry. An entry of the level `n` has `4^n`
    /// micro-triangles.
    pub subdivision_level: u32,
    /// The format of the opacity values.
    pub format: OpacityMicromapFormat,
    /// The opacity values, packed from the least significant bit of the first
    /// byte, in the order in which the graphics API numbers the
    /// micro-triangles. The length is `4^n` bits in the format
    /// [`OpacityMicromapFormat::TwoState`] and twice as many in the format
    /// [`OpacityMicromapFormat::FourState`], and at least 1 byte.
    pub data: &'a [u8],
}

/// The entries of a [`Micromap`](crate::Micromap) in device memory, which the
/// crate checked and copied from host data.
///
/// [`MicromapBuildDesc::from_data`](crate::MicromapBuildDesc::from_data)
/// describes the build of the entries, and [`OpacityMicromapLinkData`]
/// describes which entry each triangle of a geometry uses. Nothing else can
/// write the buffers, so the entries stay valid.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_micromap`](crate::CommandEncoder::build_micromap).
#[derive(Debug)]
pub struct MicromapData {
    device: Device,
    data: Buffer,
    triangles: Buffer,
    kinds: Vec<EntryKind>,
    histogram: Rc<[MicromapUsage]>,
}

impl MicromapData {
    /// Copies `entries` to `device`, in their order.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_micromap`](crate::CommandEncoder::build_micromap).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no opacity micromaps, or
    /// when the level of an entry is above 3 on Vulkan or above 12 on CUDA.
    /// slang-rhi does not report the largest level of a
    /// device, and every Vulkan device with opacity micromaps takes the level
    /// 3. The unsafe [`MicromapBuildDesc::new`](crate::MicromapBuildDesc::new)
    /// takes the levels above it.
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `entries` is empty, when the data
    /// of an entry does not have the length that its level and its format
    /// need, or when the data of all entries needs an offset above a `u32`.
    /// An error of an entry names it. Returns the error of
    /// [`Device::create_buffer`] when a buffer cannot be created.
    pub fn new(device: &Device, entries: &[MicromapEntry<'_>]) -> Result<Self> {
        let operation = Operation::CreateMicromapData;
        GeometryFeature::OPACITY_MICROMAPS.check(device.info(), operation)?;
        let layout = Layout::of(entries, device.info().device_type())?;
        let usage = BufferUsage::MICROMAP_BUILD_INPUT;
        Ok(Self {
            device: device.clone(),
            data: private_buffer(device, &layout.data, usage)?,
            triangles: private_buffer(device, &layout.triangles, usage)?,
            histogram: histogram_of(&layout.kinds).into(),
            kinds: layout.kinds,
        })
    }

    /// Creates the value for the entries `kinds` over buffers of the test.
    ///
    /// It checks no feature, so it stands for the data of a device with
    /// micromaps.
    #[cfg(all(test, feature = "cpu"))]
    pub(super) fn of_buffers(
        data: Buffer,
        triangles: Buffer,
        device: Device,
        kinds: &[(u32, OpacityMicromapFormat)],
    ) -> Self {
        let kinds: Vec<EntryKind> = kinds
            .iter()
            .map(|(subdivision_level, format)| EntryKind {
                subdivision_level: *subdivision_level,
                format: *format,
            })
            .collect();
        Self {
            device,
            data,
            triangles,
            histogram: histogram_of(&kinds).into(),
            kinds,
        }
    }

    /// Returns the buffer of the opacity values, that of the records, and the
    /// histogram, whose allocation identifies the data.
    pub(super) fn build_inputs(&self) -> (&Buffer, &Buffer, &Rc<[MicromapUsage]>) {
        (&self.data, &self.triangles, &self.histogram)
    }
}

/// What a triangle of a geometry uses of a [`Micromap`](crate::Micromap), for
/// [`OpacityMicromapLinkData::indexed`].
///
/// The enumeration is non-exhaustive, so a later version can add uses, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`OpacityMicromapLinkData`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OpacityMicromapIndex {
    /// The entry of this index.
    Entry(u32),
    /// One state for the whole triangle, and no entry.
    Special(OpacityMicromapSpecialIndex),
}

/// Which entry of a [`MicromapData`] each triangle of a geometry uses, which
/// the crate checked against the entries.
///
/// [`OpacityMicromapLink::from_data`](crate::OpacityMicromapLink::from_data)
/// links a micromap that was built from the same [`MicromapData`]. The value
/// stays valid after the program drops the [`MicromapData`].
///
/// # Examples
///
/// This example gives the first of three triangles the entry 1 of `data` and
/// makes the second one opaque and the third one transparent. It needs a
/// device with opacity micromaps, so it is compiled but not run:
///
/// ```no_run
/// use slang_rhi::{
///     Device, MicromapData, OpacityMicromapIndex, OpacityMicromapLinkData,
///     OpacityMicromapSpecialIndex,
/// };
///
/// fn link_data(
///     device: &Device,
///     data: &MicromapData,
/// ) -> slang_rhi::Result<OpacityMicromapLinkData> {
///     let indices = [
///         OpacityMicromapIndex::Entry(1),
///         OpacityMicromapIndex::Special(OpacityMicromapSpecialIndex::FullyOpaque),
///         OpacityMicromapIndex::Special(OpacityMicromapSpecialIndex::FullyTransparent),
///     ];
///     OpacityMicromapLinkData::indexed(device, data, &indices)
/// }
/// # let _ = link_data;
/// ```
#[derive(Debug)]
pub struct OpacityMicromapLinkData {
    source: Rc<[MicromapUsage]>,
    usage: Vec<MicromapUsage>,
    base: u32,
    triangle_count: u32,
    indices: Option<LinkIndices>,
}

/// The index buffer of a link with the values that it holds.
#[derive(Debug)]
struct LinkIndices {
    buffer: Buffer,
    values: Rc<[u32]>,
}

impl OpacityMicromapLinkData {
    /// Gives the triangle `i` of a geometry of `triangle_count` triangles the
    /// entry `base + i` of `data`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_micromap`](crate::CommandEncoder::build_micromap).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when `base`
    /// is above 0 on CUDA, because OptiX gives the triangle `i` the entry `i`
    /// in a link without indices. [`OpacityMicromapLinkData::indexed`] names
    /// other entries there. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// `triangle_count` is 0 or when a triangle would use an entry past those
    /// of `data`, and names the triangle.
    pub fn linear(data: &MicromapData, base: u32, triangle_count: u32) -> Result<Self> {
        Ok(Self {
            source: Rc::clone(&data.histogram),
            usage: linear_usage(
                &data.kinds,
                base,
                triangle_count,
                data.device.info().device_type(),
            )?,
            base,
            triangle_count,
            indices: None,
        })
    }

    /// Gives each triangle of a geometry the entry of `data` or the state that
    /// its element of `indices` names.
    ///
    /// # Examples
    ///
    /// See the example of [`OpacityMicromapLinkData`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `data` belongs to another device,
    /// when an index names an entry past those of `data`, and names the
    /// triangle, or when no index names an entry, because a link needs at
    /// least one. Returns the error of [`Device::create_buffer`] when the
    /// index buffer cannot be created.
    pub fn indexed(
        device: &Device,
        data: &MicromapData,
        indices: &[OpacityMicromapIndex],
    ) -> Result<Self> {
        check_device(
            data.device.as_non_null(),
            device.as_non_null(),
            "the data of the micromap",
            Operation::CreateOpacityMicromapLinkData,
        )?;
        let (usage, triangle_count) = indexed_usage(&data.kinds, indices)?;
        let values: Rc<[u32]> = indices
            .iter()
            .map(|index| match *index {
                OpacityMicromapIndex::Entry(entry) => entry,
                OpacityMicromapIndex::Special(special) => special.to_bits(),
            })
            .collect();
        Ok(Self {
            source: Rc::clone(&data.histogram),
            usage,
            base: 0,
            triangle_count,
            indices: Some(LinkIndices {
                buffer: index_buffer(device, &values)?,
                values,
            }),
        })
    }

    /// Creates the value for the indices `values` in a buffer of the test,
    /// each of which names an entry of `data`.
    #[cfg(all(test, feature = "cpu"))]
    pub(super) fn of_buffer(data: &MicromapData, buffer: Buffer, values: &[u32]) -> Result<Self> {
        let indices: Vec<OpacityMicromapIndex> = values
            .iter()
            .copied()
            .map(OpacityMicromapIndex::Entry)
            .collect();
        let (usage, triangle_count) = indexed_usage(&data.kinds, &indices)?;
        Ok(Self {
            source: Rc::clone(&data.histogram),
            usage,
            base: 0,
            triangle_count,
            indices: Some(LinkIndices {
                buffer,
                values: values.into(),
            }),
        })
    }

    /// Returns the histogram whose allocation identifies the
    /// [`MicromapData`].
    pub(super) fn source(&self) -> &Rc<[MicromapUsage]> {
        &self.source
    }

    pub(super) fn usage(&self) -> &[MicromapUsage] {
        &self.usage
    }

    pub(super) fn base(&self) -> u32 {
        self.base
    }

    pub(super) fn triangle_count(&self) -> u32 {
        self.triangle_count
    }

    /// Returns the index buffer and the values that it holds.
    pub(super) fn indices(&self) -> Option<(&Buffer, &Rc<[u32]>)> {
        self.indices
            .as_ref()
            .map(|indices| (&indices.buffer, &indices.values))
    }
}

/// The level and the format of one entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntryKind {
    subdivision_level: u32,
    format: OpacityMicromapFormat,
}

/// The bytes of the two input buffers of a build and the kinds of its
/// entries.
#[derive(Debug)]
struct Layout {
    data: Vec<u8>,
    triangles: Vec<u8>,
    kinds: Vec<EntryKind>,
}

impl Layout {
    /// Checks `entries` for a device of the type `device_type` and lays their
    /// data out without gaps. Vulkan takes an entry at any byte offset, and the
    /// headers of OptiX state no alignment of the offset.
    fn of(entries: &[MicromapEntry<'_>], device_type: DeviceType) -> Result<Self> {
        let operation = Operation::CreateMicromapData;
        if entries.is_empty() {
            return Err(Error::invalid(operation, "there are no entries"));
        }
        if !u32::try_from(entries.len()).is_ok_and(|count| count <= MAX_ENTRIES) {
            return Err(Error::invalid(
                operation,
                format!("there are more than {MAX_ENTRIES} entries"),
            ));
        }
        let largest = largest_level(device_type);
        let mut layout = Self {
            data: Vec::new(),
            triangles: Vec::new(),
            kinds: Vec::with_capacity(entries.len()),
        };
        for (index, entry) in entries.iter().enumerate() {
            let MicromapEntry {
                subdivision_level,
                format,
                data,
            } = *entry;
            let level = u16::try_from(subdivision_level)
                .ok()
                .filter(|_| subdivision_level <= largest)
                .ok_or_else(|| {
                    Error::unsupported(
                        operation,
                        format!(
                            "the entry {index} has the subdivision level {subdivision_level}, and the largest one on {device_type:?} is {largest}"
                        ),
                    )
                })?;
            let needed = data_size(subdivision_level, format);
            if data.len() != needed {
                return Err(Error::invalid(
                    operation,
                    format!(
                        "the entry {index} has {} bytes of data, and the level {subdivision_level} of {format:?} needs {needed}",
                        data.len()
                    ),
                ));
            }
            let data_offset = u32::try_from(layout.data.len()).map_err(|_overflow| {
                Error::invalid(
                    operation,
                    format!("the data before the entry {index} is larger than a u32 offset"),
                )
            })?;
            let record = MicromapTriangle {
                data_offset,
                subdivision_level: level,
                format,
            };
            layout.data.extend_from_slice(data);
            layout.triangles.extend_from_slice(&record.to_bytes());
            layout.kinds.push(EntryKind {
                subdivision_level,
                format,
            });
        }
        Ok(layout)
    }
}

/// Returns the largest subdivision level that every device of the type
/// `device_type` with opacity micromaps takes.
fn largest_level(device_type: DeviceType) -> u32 {
    match device_type {
        DeviceType::Cuda => MAX_SUBDIVISION_LEVEL,
        DeviceType::Default | DeviceType::D3d12 | DeviceType::Vulkan | DeviceType::Cpu => {
            VULKAN_SUBDIVISION_LEVEL
        }
    }
}

/// Returns the size in bytes of the data of an entry, whose level is at most
/// [`MAX_SUBDIVISION_LEVEL`].
fn data_size(subdivision_level: u32, format: OpacityMicromapFormat) -> usize {
    let bits_per_triangle = match format {
        OpacityMicromapFormat::TwoState => 1,
        OpacityMicromapFormat::FourState => 2,
    };
    let bits: usize = bits_per_triangle << (2 * subdivision_level);
    bits.div_ceil(8)
}

/// Counts the entries of each kind, in the order in which the kinds first
/// occur.
fn histogram_of<'k>(kinds: impl IntoIterator<Item = &'k EntryKind>) -> Vec<MicromapUsage> {
    let mut histogram: Vec<MicromapUsage> = Vec::new();
    for kind in kinds {
        let one = MicromapUsage {
            count: 1,
            subdivision_level: kind.subdivision_level,
            format: kind.format,
        };
        match histogram.iter_mut().find(|usage| same_kind(usage, &one)) {
            Some(usage) => usage.count += 1,
            None => histogram.push(one),
        }
    }
    histogram
}

fn past_the_entries(triangle: impl std::fmt::Display, entry: u64, count: usize) -> Error {
    Error::invalid(
        Operation::CreateOpacityMicromapLinkData,
        format!("the triangle {triangle} uses the entry {entry}, and the data has {count} entries"),
    )
}

/// Returns the usage of a link in which `triangle_count` triangles use the
/// entries `kinds` from the entry `base` on, on a device of the type
/// `device_type`.
fn linear_usage(
    kinds: &[EntryKind],
    base: u32,
    triangle_count: u32,
    device_type: DeviceType,
) -> Result<Vec<MicromapUsage>> {
    check_linear_base(base, device_type, Operation::CreateOpacityMicromapLinkData)?;
    if triangle_count == 0 {
        return Err(Error::invalid(
            Operation::CreateOpacityMicromapLinkData,
            "the link has no triangles",
        ));
    }
    let entries = u64::try_from(kinds.len()).unwrap_or(u64::MAX);
    let first = u64::from(base);
    if first + u64::from(triangle_count) > entries {
        let triangle = entries.saturating_sub(first);
        return Err(past_the_entries(triangle, first + triangle, kinds.len()));
    }
    let used = kinds
        .iter()
        .zip(0_u64..)
        .filter(|(_, entry)| (first..first + u64::from(triangle_count)).contains(entry))
        .map(|(kind, _)| kind);
    Ok(histogram_of(used))
}

/// Returns the usage of a link in which each triangle uses the entry of
/// `kinds` or the state that its element of `indices` names, and the count of
/// the triangles.
fn indexed_usage(
    kinds: &[EntryKind],
    indices: &[OpacityMicromapIndex],
) -> Result<(Vec<MicromapUsage>, u32)> {
    let operation = Operation::CreateOpacityMicromapLinkData;
    let triangle_count = u32::try_from(indices.len()).map_err(|_overflow| {
        Error::invalid(operation, "there are more triangles than a u32 counts")
    })?;
    let mut used = Vec::new();
    for (triangle, index) in indices.iter().enumerate() {
        if let OpacityMicromapIndex::Entry(entry) = *index {
            let kind = usize::try_from(entry)
                .ok()
                .and_then(|entry| kinds.get(entry))
                .ok_or_else(|| past_the_entries(triangle, u64::from(entry), kinds.len()))?;
            used.push(kind);
        }
    }
    if used.is_empty() {
        return Err(Error::invalid(
            operation,
            "no triangle uses an entry of the micromap, and a link needs at least one that does",
        ));
    }
    Ok((histogram_of(used), triangle_count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use OpacityMicromapFormat::{FourState, TwoState};

    fn entry(
        subdivision_level: u32,
        format: OpacityMicromapFormat,
        data: &[u8],
    ) -> MicromapEntry<'_> {
        MicromapEntry {
            subdivision_level,
            format,
            data,
        }
    }

    fn usage(count: u32, subdivision_level: u32, format: OpacityMicromapFormat) -> MicromapUsage {
        MicromapUsage {
            count,
            subdivision_level,
            format,
        }
    }

    fn assert_refused<T: std::fmt::Debug>(result: Result<T>, kind: ErrorKind, fragment: &str) {
        let error = result.expect_err(fragment);
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(fragment), "{error}");
    }

    #[test]
    fn a_layout_packs_the_data_and_computes_each_record_and_the_histogram() {
        let level2 = [1, 2, 3, 4];
        let entries = [
            entry(1, TwoState, &[0xA]),
            entry(2, FourState, &level2),
            entry(1, TwoState, &[0x5]),
            entry(1, FourState, &[0xE4]),
        ];
        let layout = Layout::of(&entries, DeviceType::Vulkan).expect("valid");
        assert_eq!(layout.data, [0xA, 1, 2, 3, 4, 0x5, 0xE4]);
        assert_eq!(
            layout.triangles,
            [
                [0, 0, 0, 0, 1, 0, 1, 0],
                [1, 0, 0, 0, 2, 0, 2, 0],
                [5, 0, 0, 0, 1, 0, 1, 0],
                [6, 0, 0, 0, 1, 0, 2, 0],
            ]
            .concat()
        );
        assert_eq!(
            histogram_of(&layout.kinds),
            [
                usage(2, 1, TwoState),
                usage(1, 2, FourState),
                usage(1, 1, FourState)
            ]
        );
    }

    #[test]
    fn the_data_of_an_entry_has_exactly_the_bits_of_its_micro_triangles() {
        for (level, two_state, four_state) in [
            (0, 1, 1),
            (1, 1, 1),
            (2, 2, 4),
            (3, 8, 16),
            (12, 2_097_152, 4_194_304),
        ] {
            assert_eq!(data_size(level, TwoState), two_state);
            assert_eq!(data_size(level, FourState), four_state);
        }
        for data in [&[][..], &[0; 7], &[0; 9]] {
            assert_refused(
                Layout::of(
                    &[entry(0, TwoState, &[1]), entry(3, TwoState, data)],
                    DeviceType::Vulkan,
                ),
                ErrorKind::InvalidArgument,
                "the entry 1 has",
            );
        }
        assert_refused(
            Layout::of(&[], DeviceType::Vulkan),
            ErrorKind::InvalidArgument,
            "no entries",
        );
    }

    #[test]
    fn the_level_of_an_entry_has_a_bound_for_each_device_type() {
        for (device_type, largest) in [(DeviceType::Vulkan, 3), (DeviceType::Cuda, 12)] {
            assert_eq!(largest_level(device_type), largest);
            for level in [largest + 1, u32::MAX] {
                assert_refused(
                    Layout::of(&[entry(level, TwoState, &[0])], device_type),
                    ErrorKind::Unsupported,
                    &format!("the entry 0 has the subdivision level {level}"),
                );
            }
        }
        Layout::of(&[entry(3, TwoState, &[0; 8])], DeviceType::Vulkan).expect("the bound");
    }

    /// The kinds of four entries of three kinds.
    fn kinds() -> Vec<EntryKind> {
        [(0, TwoState), (1, TwoState), (1, TwoState), (1, FourState)]
            .into_iter()
            .map(|(subdivision_level, format)| EntryKind {
                subdivision_level,
                format,
            })
            .collect()
    }

    #[test]
    fn the_usage_of_a_linear_link_counts_the_entries_from_the_base() {
        let usage_of = |base, count| linear_usage(&kinds(), base, count, DeviceType::Vulkan);
        assert_eq!(
            usage_of(1, 3).expect("valid"),
            [usage(2, 1, TwoState), usage(1, 1, FourState)]
        );
        assert_eq!(usage_of(0, 1).expect("valid"), [usage(1, 0, TwoState)]);
        for (base, count, fragment) in [
            (0, 0, "no triangles"),
            (2, 3, "the triangle 2 uses the entry 4, and the data has 4"),
            (4, 1, "the triangle 0 uses the entry 4"),
            (
                u32::MAX,
                u32::MAX,
                "the triangle 0 uses the entry 4294967295",
            ),
        ] {
            assert_refused(usage_of(base, count), ErrorKind::InvalidArgument, fragment);
        }
    }

    #[test]
    fn a_linear_link_starts_at_the_first_entry_on_cuda() {
        let usage_of = |base| linear_usage(&kinds(), base, 1, DeviceType::Cuda);
        assert_eq!(usage_of(0).expect("the base 0"), [usage(1, 0, TwoState)]);
        for base in [1, u32::MAX] {
            assert_refused(
                usage_of(base),
                ErrorKind::Unsupported,
                &format!("a link without indices starts at the entry {base}"),
            );
        }
    }

    #[test]
    fn the_usage_of_an_indexed_link_counts_each_use_and_no_special_index() {
        use OpacityMicromapIndex::{Entry, Special};
        let special = Special(OpacityMicromapSpecialIndex::FullyOpaque);
        assert_eq!(
            indexed_usage(&kinds(), &[Entry(3), special, Entry(0), Entry(3)]).expect("valid"),
            (vec![usage(2, 1, FourState), usage(1, 0, TwoState)], 4)
        );
        for (indices, fragment) in [
            (&[][..], "no triangle uses"),
            (&[special, special], "no triangle uses"),
            (&[Entry(0), Entry(4)], "the triangle 1 uses the entry 4"),
            (
                &[Entry(u32::MAX)],
                "the triangle 0 uses the entry 4294967295",
            ),
        ] {
            assert_refused(
                indexed_usage(&kinds(), indices),
                ErrorKind::InvalidArgument,
                fragment,
            );
        }
    }

    #[test]
    fn no_entry_has_the_value_of_a_special_index() {
        for special in [
            OpacityMicromapSpecialIndex::FullyTransparent,
            OpacityMicromapSpecialIndex::FullyOpaque,
            OpacityMicromapSpecialIndex::FullyUnknownTransparent,
            OpacityMicromapSpecialIndex::FullyUnknownOpaque,
        ] {
            assert!(special.to_bits() >= MAX_ENTRIES);
        }
    }
}

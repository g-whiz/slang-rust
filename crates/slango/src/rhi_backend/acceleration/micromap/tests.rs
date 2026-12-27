use slang_rhi::{OpacityMicromapFormat, OpacityMicromapSpecialIndex};

use super::{rhi_entry, rhi_index};
use crate::acceleration::{OpacityMicromapEntry, OpacityMicromapIndex};

#[test]
fn each_index_maps_to_that_of_slang_rhi_of_the_same_meaning() {
    for (index, special) in [
        (
            OpacityMicromapIndex::Transparent,
            OpacityMicromapSpecialIndex::FullyTransparent,
        ),
        (
            OpacityMicromapIndex::Opaque,
            OpacityMicromapSpecialIndex::FullyOpaque,
        ),
        (
            OpacityMicromapIndex::UnknownTransparent,
            OpacityMicromapSpecialIndex::FullyUnknownTransparent,
        ),
        (
            OpacityMicromapIndex::UnknownOpaque,
            OpacityMicromapSpecialIndex::FullyUnknownOpaque,
        ),
    ] {
        assert_eq!(
            rhi_index(index),
            slang_rhi::OpacityMicromapIndex::Special(special)
        );
    }
    assert_eq!(
        rhi_index(OpacityMicromapIndex::Entry(7)),
        slang_rhi::OpacityMicromapIndex::Entry(7)
    );
}

#[test]
fn an_entry_keeps_its_level_its_format_and_its_bits() {
    for (entry, level, format) in [
        (
            OpacityMicromapEntry::two_state(1, &[5]),
            1,
            OpacityMicromapFormat::TwoState,
        ),
        (
            OpacityMicromapEntry::four_state(20, &[5]),
            20,
            OpacityMicromapFormat::FourState,
        ),
    ] {
        let entry = rhi_entry(entry);
        assert_eq!(entry.subdivision_level, level);
        assert_eq!(entry.format, format);
        assert_eq!(entry.data, [5]);
    }
}

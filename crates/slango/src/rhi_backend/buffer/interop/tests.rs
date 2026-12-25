use slang_rhi::BufferUsage;

use super::super::usages;
use super::{check_usage, element_count};
use crate::error::ErrorKind;

#[test]
fn a_buffer_with_the_uses_of_slango_and_more_is_wrappable() {
    check_usage(usages()).expect("the uses of slango");
    check_usage(usages() | BufferUsage::SHARED).expect("the uses of slango and another");
}

#[test]
fn a_buffer_that_lacks_a_use_of_slango_is_refused_with_its_name() {
    for (name, usage) in usages().iter_names() {
        let error = check_usage(usages() - usage).expect_err("a use is missing");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot wrap a buffer of slang-rhi: the buffer lacks the uses {name}, which every buffer of slango has"
            )
        );
    }
}

#[test]
fn elements_fill_the_bytes_of_a_buffer_or_it_is_refused() {
    assert_eq!(element_count(16, 4).expect("four elements"), 4);
    assert_eq!(element_count(48, 48).expect("one element"), 1);
    for (size, stride) in [(18, 4), (4, 16), (16, 0)] {
        let error = element_count(size, stride).expect_err("no whole number of elements");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot wrap a buffer of slang-rhi: the buffer has {size} bytes, which are no whole number of elements of {stride} bytes"
            )
        );
    }
}

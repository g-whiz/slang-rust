use slang_rhi::ComparisonFunc;

use super::compare_to_rhi;
use crate::sampler::CompareFunction;

#[test]
fn each_comparison_maps_to_the_function_of_the_same_name() {
    for (compare, expected) in [
        (CompareFunction::Never, ComparisonFunc::Never),
        (CompareFunction::Less, ComparisonFunc::Less),
        (CompareFunction::Equal, ComparisonFunc::Equal),
        (CompareFunction::LessEqual, ComparisonFunc::LessEqual),
        (CompareFunction::Greater, ComparisonFunc::Greater),
        (CompareFunction::NotEqual, ComparisonFunc::NotEqual),
        (CompareFunction::GreaterEqual, ComparisonFunc::GreaterEqual),
        (CompareFunction::Always, ComparisonFunc::Always),
    ] {
        assert_eq!(compare_to_rhi(compare), expected);
    }
}

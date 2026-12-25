use slang_compiler::reflection::ScalarType;
use slang_rhi::CooperativeVectorComponentType as Component;

use super::{
    Product, TRAINING, VECTORS, component_type, input_reading, interpretation, missing_feature,
    unsupported_use,
};
use crate::cooperative::CooperativeVectorSupport;

const HALVES: Product = Product {
    input: Component::Float16,
    interpretation: Component::Float16,
    matrix: Component::Float16,
    bias: Some(Component::Float16),
    result: Component::Float16,
    transpose: false,
};

#[test]
fn a_product_runs_as_an_entry_of_the_same_types() {
    assert!(HALVES.runs_as(HALVES));
    let without_bias = Product {
        bias: None,
        ..HALVES
    };
    assert!(without_bias.runs_as(HALVES));
}

#[test]
fn a_product_with_another_type_does_not_run() {
    let float = Component::Float32;
    let others = [
        Product {
            input: float,
            ..HALVES
        },
        Product {
            interpretation: float,
            ..HALVES
        },
        Product {
            matrix: float,
            ..HALVES
        },
        Product {
            bias: Some(float),
            ..HALVES
        },
        Product {
            result: float,
            ..HALVES
        },
    ];
    for other in others {
        assert!(!other.runs_as(HALVES), "{other:?}");
    }
}

#[test]
fn only_an_entry_that_allows_a_transposed_matrix_runs_one() {
    let transposed = Product {
        transpose: true,
        ..HALVES
    };
    assert!(!transposed.runs_as(HALVES));
    assert!(transposed.runs_as(transposed));
    assert!(HALVES.runs_as(transposed));
}

#[test]
fn a_scalar_type_maps_to_the_component_type_of_the_same_type() {
    assert_eq!(
        component_type(ScalarType::Float16),
        Some(Component::Float16)
    );
    assert_eq!(component_type(ScalarType::Int8), Some(Component::Sint8));
    assert_eq!(component_type(ScalarType::Uint32), Some(Component::Uint32));
    for scalar in [ScalarType::None, ScalarType::Bool, ScalarType::Bfloat16] {
        assert_eq!(component_type(scalar), None, "{scalar:?}");
    }
}

#[test]
fn packed_input_maps_to_a_packed_type() {
    let cases = [
        (ScalarType::Int8, 1, Some(Component::Sint8)),
        (ScalarType::Int8, 4, Some(Component::Sint8Packed)),
        (ScalarType::Uint8, 4, Some(Component::Uint8Packed)),
        (ScalarType::Float16, 4, None),
    ];
    for (scalar, packing, expected) in cases {
        assert_eq!(interpretation(scalar, packing), expected, "{scalar:?}");
    }
}

#[test]
fn a_message_tells_a_packed_input_from_one_that_is_not() {
    assert_eq!(input_reading(ScalarType::Int8, 1), "Int8");
    assert_eq!(
        input_reading(ScalarType::Int8, 4),
        "Int8 packed 4 to a component"
    );
}

#[test]
fn a_device_lacks_the_first_feature_that_it_does_not_offer() {
    let none = CooperativeVectorSupport::new(false, false);
    let products = CooperativeVectorSupport::new(true, false);
    let both = CooperativeVectorSupport::new(true, true);
    let cases = [
        (none, false, Some((VECTORS, "uses cooperative vectors"))),
        (none, true, Some((VECTORS, "uses cooperative vectors"))),
        (products, false, None),
        (
            products,
            true,
            Some((TRAINING, "accumulates into a cooperative vector matrix")),
        ),
        (both, false, None),
        (both, true, None),
    ];
    for (support, trains, expected) in cases {
        assert_eq!(
            missing_feature(support, trains),
            expected.map(|(feature, _)| feature),
            "{support:?} {trains}"
        );
        assert_eq!(
            unsupported_use(support, "uses cooperative vectors", trains),
            expected.map(|(feature, what)| format!("{what}, which needs {feature}")),
            "{support:?} {trains}"
        );
    }
}

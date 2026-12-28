//! The tests of the lookup of a field in a parameter whose parts have no name, and
//! in a structure that inherits.

use slang_rhi::{ErrorKind, ShaderObject};

use super::cpu_device;
use crate::common::{float_buffer, pipeline_entry, read, run, set_buffer};

const SHADER: &str = r#"
struct Holds { float before; Tuple<float, float> inner; float after; };
uniform Tuple<float, float> pair;
uniform Optional<float> maybe;
uniform Holds holds;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain()
{
    values[0] = holds.before + (maybe.hasValue ? maybe.value : 0.0);
    values[1] = pair._1;
    values[2] = holds.after;
}
"#;

#[test]
fn a_part_without_a_name_is_not_found_on_the_cpu() {
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(&device, "names", SHADER, "computeMain");
    let values = float_buffer(&device, &[9.0; 3]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        for path in [
            "pair.missing",
            "pair._0",
            "maybe.value",
            "maybe.hasValue",
            "holds.inner._0",
            "holds.after.missing",
        ] {
            let error = root.offset_of(path).expect_err("no field has the name");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{path}: {error}");
            assert_eq!(root.find_offset(path)?, None, "{path}");
        }
        let numbers = [
            ("holds.before", vec![1.0_f32]),
            ("holds.after", vec![3.0]),
            ("pair", vec![0.0, 2.0]),
        ];
        for (path, numbers) in numbers {
            let bytes: Vec<u8> = numbers.into_iter().flat_map(f32::to_le_bytes).collect();
            let offset = root.offset_of(path)?;
            root.set_data(offset, &bytes)?;
        }
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [1.0, 2.0, 3.0]);
    assert_eq!(messages.errors(), []);
}

const DERIVED: &str = r#"
struct Base { float x; float both; };
struct Mid : Base { float2 m; uint8_t t; };
struct Derived : Mid { float y; float both; };
struct Holds { float before; Derived item; };
uniform Derived subject;
uniform Holds holds;
ConstantBuffer<Derived> block;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain()
{
    let own = subject;
    values[0] = own.x;
    values[1] = Base(own).both;
    values[2] = own.m.y;
    values[3] = float(own.t);
    values[4] = own.y;
    values[5] = own.both;
    values[6] = block.x;
    values[7] = block.m.x;
    values[8] = block.y;
    values[9] = holds.item.x;
    values[10] = holds.item.y;
}
"#;

/// Returns the message of the failure to find `path`, which names an inherited
/// field.
fn inherited(object: &ShaderObject<'_>, path: &str) -> String {
    let error = object.find_offset(path).expect_err(path);
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{path}: {error}");
    let own = object.offset_of(path).expect_err(path);
    assert_eq!(own.to_string(), error.to_string(), "{path}");
    error.to_string()
}

#[test]
fn the_fields_of_a_structure_that_inherits_are_found_at_their_offsets_on_the_cpu() {
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(&device, "derived", DERIVED, "computeMain");
    let values = float_buffer(&device, &[0.0; 11]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        for (path, found) in [
            ("subject.x", "`subject.$base.$base.x`"),
            ("subject.m", "`subject.$base.m`"),
            ("subject.$base.x", "`subject.$base.$base.x`"),
            ("holds.item.t", "`holds.item.$base.t`"),
        ] {
            let text = inherited(root, path);
            assert!(text.contains(found), "{path}: {text}");
        }
        for path in ["subject.missing", "subject.$base.y", "subject.x.missing"] {
            assert_eq!(root.find_offset(path)?, None, "{path}");
            let error = root.offset_of(path).expect_err(path);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{path}: {error}");
        }
        for (path, number) in [
            ("subject.$base.$base.x", 1.0_f32),
            ("subject.$base.$base.both", 2.0),
            ("subject.y", 5.0),
            ("subject.both", 6.0),
            ("holds.item.$base.$base.x", 10.0),
            ("holds.item.y", 11.0),
        ] {
            let offset = root.offset_of(path)?;
            root.set_data(offset, &number.to_le_bytes())?;
        }
        let vector: Vec<u8> = [0.0_f32, 3.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let offset = root.offset_of("subject.$base.m")?;
        root.set_data(offset, &vector)?;
        let offset = root.offset_of("subject.$base.t")?;
        root.set_data(offset, &[4])?;
        let place = root.offset_of("block")?;
        let mut block = root.object(place)?;
        assert!(inherited(&block, "x").contains("`$base.$base.x`"));
        for (path, number) in [("$base.$base.x", 7.0_f32), ("y", 9.0)] {
            let offset = block.offset_of(path)?;
            block.set_data(offset, &number.to_le_bytes())?;
        }
        let vector: Vec<u8> = [8.0_f32, 0.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let offset = block.offset_of("$base.m")?;
        block.set_data(offset, &vector)?;
        drop(block);
        set_buffer(root, "values", &values)
    });
    let numbers: Vec<f32> = (1_u8..=11).map(f32::from).collect();
    assert_eq!(read(&device, &values), numbers);
    assert_eq!(messages.errors(), []);
}

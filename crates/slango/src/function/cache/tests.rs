use super::super::generate::{Form, Key};
use super::Cache;
use crate::error::{Error, ErrorKind};

fn key(function: &str, arguments: &[Form], result: bool) -> Key {
    Key {
        function: function.to_owned(),
        arguments: arguments.to_vec(),
        result,
    }
}

#[test]
fn a_kernel_is_created_once_for_each_function_form_of_an_argument_and_result() {
    let cache = Cache::default();
    let keys = [
        key("f", &[Form::Value, Form::Value], false),
        key("f", &[Form::Value, Form::Value], true),
        key("f", &[Form::Value, Form::Tensor], false),
        key("f", &[Form::Tensor, Form::Value], false),
        key("g", &[Form::Value, Form::Value], false),
    ];
    for round in 0..2 {
        for (number, key) in keys.iter().enumerate() {
            let name = cache
                .get_or_create(key.clone(), |_, name| {
                    assert_eq!(round, 0, "the cache holds {key:?}");
                    Ok(name.to_owned())
                })
                .expect("a kernel");
            assert_eq!(name, format!("slango_generated_{number}"));
        }
    }
    assert_eq!(cache.len(), keys.len());
}

#[test]
fn a_failed_kernel_is_not_kept_and_its_module_name_is_not_used_again() {
    let cache = Cache::<String>::default();
    let key = key("f", &[], false);
    let error = cache
        .get_or_create(key.clone(), |_, _| {
            Err(Error::new(ErrorKind::Compile, "call a function"))
        })
        .expect_err("the kernel cannot be created");
    assert_eq!(error.kind(), ErrorKind::Compile);
    assert_eq!(cache.len(), 0);
    let name = cache
        .get_or_create(key, |_, name| Ok(name.to_owned()))
        .expect("a kernel");
    assert_eq!(name, "slango_generated_1");
}

use super::neural_for;
use crate::module::Origin;

#[test]
fn only_a_module_of_the_program_gets_the_neural_module_of_the_device() {
    assert_eq!(neural_for(Origin::Program, Some("neural")), Some("neural"));
    assert_eq!(neural_for(Origin::Program, None::<&str>), None);
    assert_eq!(neural_for(Origin::Crate, Some("neural")), None);
}

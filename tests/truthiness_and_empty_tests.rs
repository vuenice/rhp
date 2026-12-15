use rhp::run_source_with_vm;
use rhp::vm::PhpValue;

#[test]
fn test_string_zero_and_false_are_truthy() {
    let src = r#"
        $if_zero = "0" ? true : false;
        $if_false = "false" ? true : false;

        $cond_zero = false;
        if ("0") {
            $cond_zero = true;
        }

        $cond_false = false;
        if ("false") {
            $cond_false = true;
        }

        $not_zero = !"0";
        $not_false = !"false";

        $bool_zero = bool("0");
        $bool_false = bool("false");

        $and_both = ("0" && "false") ? true : false;
        $empty_str_truthy = "" ? true : false;
    "#;

    let (vm, _) = run_source_with_vm(src).expect("truthiness script should succeed");

    assert_eq!(vm.get_main_variable("$if_zero").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$if_false").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$cond_zero").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$cond_false").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$not_zero").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$not_false").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$bool_zero").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$bool_false").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$and_both").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$empty_str_truthy").unwrap(), &PhpValue::Bool(false));
}

#[test]
fn test_empty_semantics() {
    let src = r#"
        $e_str_zero = empty("0");
        $e_str_false = empty("false");
        $e_null = empty(null);
        $e_float_zero = empty(0.0);
        $e_empty_arr = empty([]);
        $e_int_00 = empty(00);
        $e_int_0 = empty(0);
        $e_bool_false = empty(false);
        $e_empty_str = empty("");

        // Non-empty cases
        $ne_str_one = empty("1");
        $ne_str_true = empty("true");
        $ne_int_one = empty(1);
        $ne_float = empty(0.5);
        $ne_arr = empty([1]);
        $ne_bool_true = empty(true);
    "#;

    let (vm, _) = run_source_with_vm(src).expect("empty() script should succeed");

    assert_eq!(vm.get_main_variable("$e_str_zero").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_str_false").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_null").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_float_zero").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_empty_arr").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_int_00").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_int_0").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_bool_false").unwrap(), &PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$e_empty_str").unwrap(), &PhpValue::Bool(true));

    assert_eq!(vm.get_main_variable("$ne_str_one").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$ne_str_true").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$ne_int_one").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$ne_float").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$ne_arr").unwrap(), &PhpValue::Bool(false));
    assert_eq!(vm.get_main_variable("$ne_bool_true").unwrap(), &PhpValue::Bool(false));
}

use rhp::parser::parse;
use rhp::type_system::check_program;
use rhp::{run_source_with_vm, PhpValue};

#[test]
fn test_let_block_scope_shadowing_runtime_isolation() {
    let source = r#"
        fun compute() -> int {
            #let $x: int
            $x: int = 10;
            if (true) {
                #let $x: int
                $x: int = 99;
                $inner = $x;
            }
            return $x;
        }
        $result = compute();
    "#;

    let (vm, _) = run_source_with_vm(source).expect("Execution should succeed");
    assert_eq!(vm.get_main_variable("$result"), Some(&PhpValue::Int(10)));
}

#[test]
fn test_let_block_scope_out_of_scope_is_type_error() {
    let source = r#"
        fun bad() -> int {
            if (true) {
                #let $secret: int
                $secret: int = 42;
            }
            return $secret;
        }
    "#;

    let program = parse(source).expect("Parse should succeed");
    let res = check_program(&program);
    assert!(
        res.is_err(),
        "Expected type error when reading #let variable outside its block"
    );
}

#[test]
fn test_const_block_scope_shadowing_and_isolation() {
    let source = r#"
        fun compute() -> int {
            #const $limit: int
            $limit: int = 5;
            if (true) {
                #const $limit: int
                $limit: int = 25;
            }
            return $limit;
        }
        $result = compute();
    "#;

    let (vm, _) = run_source_with_vm(source).expect("Execution should succeed");
    assert_eq!(vm.get_main_variable("$result"), Some(&PhpValue::Int(5)));
}

#[test]
fn test_closure_auto_captures_outer_variables_without_use() {
    let source = r#"
        $factor = 3;
        $offset = 4;
        $fn = fn($n: int) -> int {
            return $n * $factor + $offset;
        };
        $result = $fn(10);
    "#;

    let (vm, _) = run_source_with_vm(source).expect("Execution should succeed");
    assert_eq!(vm.get_main_variable("$result"), Some(&PhpValue::Int(34)));
}

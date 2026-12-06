use rhp::ast::stmt::StmtKind;
use rhp::ir::opcode::OpCode;
use rhp::ir::IrLowerer;
use rhp::lexer::Lexer;
use rhp::lint::formatter::format_source;
use rhp::parser::parse;
use rhp::type_system::parse_and_check;
use rhp::vm::VM;

#[test]
fn test_valid_function_and_local_var_contracts() {
    let code = r#"<?php
class ValidationException extends Exception {}
class IoException extends Exception {}

#param $a: u8
#param $b: list<map<string, u8 | null>>
#returns f64 | list<f64>
#throws ValidationException
#throws IoException
function compute($a: int, $b: array): float | array {
    #var $limit: u16
    $limit: int = 100;
    return 1.5;
}
"#;

    let typed = parse_and_check(code).expect("valid contracts should pass type checking");
    let json = typed.program.contracts_to_json();
    assert!(json.contains("\"target_name\":\"compute\""));
    assert!(json.contains("\"kind\":\"param\""));
    assert!(json.contains("\"kind\":\"returns\""));
    assert!(json.contains("\"kind\":\"throws\""));
    assert!(json.contains("\"kind\":\"var\""));
}

#[test]
fn test_valid_throws_none_and_caught_exceptions() {
    let code = r#"<?php
class CustomException extends Exception {}

#param $x: i32
#returns u32
#throws CustomException
function risky($x: int): int {
    if ($x < 0) {
        throw new CustomException("negative");
    }
    return $x;
}

#param $x: i32
#returns u32
#throws none
function safe($x: int): int {
    try {
        return risky($x);
    } catch (CustomException $e) {
        return 0;
    }
}
"#;

    let typed = parse_and_check(code).expect("caught exception in #throws none should pass");
    let module = IrLowerer::new(Some(&typed.type_info))
        .lower_program(&typed.program)
        .expect("IR lowering should succeed");

    let safe_fn = module.functions.iter().find(|f| f.name == "safe").unwrap();
    assert!(safe_fn.no_unwind, "#throws none should set no_unwind=true");
    assert!(
        safe_fn
            .chunk
            .instructions
            .iter()
            .any(|op| matches!(op, OpCode::AssertContract { .. })),
        "debug builds should emit AssertContract guards"
    );

    let release_module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(false)
        .lower_program(&typed.program)
        .expect("IR lowering without guards should succeed");
    let release_safe = release_module
        .functions
        .iter()
        .find(|f| f.name == "safe")
        .unwrap();
    assert!(
        !release_safe
            .chunk
            .instructions
            .iter()
            .any(|op| matches!(op, OpCode::AssertContract { .. })),
        "contract guards should be configurable in release mode"
    );
}

#[test]
fn test_runtime_contract_guard_enforces_sized_scalar_bounds() {
    let code = r#"<?php
#param $x: u8
#returns u8
#throws none
function clampByte($x: int): int {
    return $x;
}
$r = clampByte(42);
"#;

    let typed = parse_and_check(code).unwrap();
    let module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(true)
        .lower_program(&typed.program)
        .unwrap();
    let mut vm = VM::new(module, false);
    vm.run().expect("42 is within u8 bounds");

    let bad_code = r#"<?php
#param $x: u8
#returns u8
#throws none
function clampByte($x: int): int {
    return $x;
}
$r = clampByte(300);
"#;
    let typed_bad = parse_and_check(bad_code).unwrap();
    let module_bad = IrLowerer::new(Some(&typed_bad.type_info))
        .with_contract_guards(true)
        .lower_program(&typed_bad.program)
        .unwrap();
    let mut vm_bad = VM::new(module_bad, false);
    let err = vm_bad.run().expect_err("300 should fail u8 runtime guard");
    let msg = format!("{}", err);
    assert!(msg.contains("u8") || msg.contains("TypeContractViolation") || msg.contains("contract"));
}

#[test]
fn test_formatter_canonicalizes_contracts() {
    let input = r#"<?php
#param   $a :  u8
#param $b:list< map< string , u8|null > >
#returns   f64|list< f64 >
#throws   none
function compute($a: int, $b: array): float | array {
    #var   $limit :  u16
    $limit: int = 100;
    return 1.5;
}
"#;
    let formatted = format_source(input);
    assert!(formatted.contains("#param $a: u8\n"));
    assert!(formatted.contains("#param $b: list<map<string, u8 | null>>\n"));
    assert!(formatted.contains("#returns f64 | list<f64>\n"));
    assert!(formatted.contains("#throws none\n"));
    assert!(formatted.contains("    #var $limit: u16\n"));
    assert!(!formatted.contains("#throws none;"));
    assert!(!formatted.contains("#param $a: u8;"));
}

#[test]
fn test_error_unknown_directive_and_hash_comment() {
    let err1 = Lexer::tokenize("<?php\n#parm $a: u8\n").unwrap_err();
    assert!(format!("{}", err1).contains("Unknown contract directive '#parm'"));

    let err2 = Lexer::tokenize("<?php\n# comment\n").unwrap_err();
    assert!(format!("{}", err2).contains("not a comment in RHP"));
}

#[test]
fn test_error_sized_scalar_and_generics_in_regular_code() {
    let err_scalar = parse("<?php\nfunction f($x: u8): int { return 1; }\n").unwrap_err();
    assert!(format!("{}", err_scalar).contains("contract"));

    let err_f64 = parse("<?php\nfunction f($x: f64): float { return 1.0; }\n").unwrap_err();
    assert!(format!("{}", err_f64).contains("contract"));

    let err_generic = parse("<?php\nfunction f($x: list<int>): int { return 1; }\n").unwrap_err();
    assert!(format!("{}", err_generic).contains("contract"));
}

#[test]
fn test_error_detached_contract_blank_line_or_comment() {
    let blank_between = r#"<?php
#param $a: u8

#returns u8
function f($a: int): int { return $a; }
"#;
    assert!(parse(blank_between).is_err());

    let blank_before_target = r#"<?php
#param $a: u8
#returns u8

function f($a: int): int { return $a; }
"#;
    assert!(parse(blank_before_target).is_err());

    let comment_between = r#"<?php
#param $a: u8
// comment
function f($a: int): int { return $a; }
"#;
    assert!(parse(comment_between).is_err());

    let same_line_semicolon = r#"<?php
#param $a: u8; #returns u8
function f($a: int): int { return $a; }
"#;
    assert!(parse(same_line_semicolon).is_err());
}

#[test]
fn test_error_bad_refinement_and_param_mismatch() {
    let bad_refine = r#"<?php
#param $a: string
#returns u8
function f($a: int): int { return 1; }
"#;
    let err = parse_and_check(bad_refine).unwrap_err();
    assert!(format!("{}", err).contains("Rule 1: Refinement"));

    let missing_param = r#"<?php
#returns u8
function f($a: int): int { return 1; }
"#;
    let err2 = parse_and_check(missing_param).unwrap_err();
    assert!(format!("{}", err2).contains("Rule 2: Params"));

    let reordered_param = r#"<?php
#param $b: u8
#param $a: u8
#returns u8
function f($a: int, $b: int): int { return 1; }
"#;
    let err3 = parse_and_check(reordered_param).unwrap_err();
    assert!(format!("{}", err3).contains("Rule 2: Params"));

    let missing_returns = r#"<?php
#param $a: u8
function f($a: int): int { return 1; }
"#;
    let err4 = parse_and_check(missing_returns).unwrap_err();
    assert!(format!("{}", err4).contains("Rule 3: Returns"));
}

#[test]
fn test_error_throws_rules() {
    let throws_nonexistent = r#"<?php
#throws MissingException
function f(): void {}
"#;
    assert!(parse_and_check(throws_nonexistent).is_err());

    let throws_non_throwable = r#"<?php
class NotAnException {}
#throws NotAnException
function f(): void {}
"#;
    let err = parse_and_check(throws_non_throwable).unwrap_err();
    assert!(format!("{}", err).contains("Throwable"));

    let uncaught_in_none = r#"<?php
class AppException extends Exception {}
#throws none
function f(): void {
    throw new AppException("boom");
}
"#;
    let err2 = parse_and_check(uncaught_in_none).unwrap_err();
    assert!(format!("{}", err2).contains("Rule 4: Throws"));
}

#[test]
fn test_error_local_var_contract() {
    let name_mismatch = r#"<?php
function f(): void {
    #var $other: u8
    $x: int = 10;
}
"#;
    let err = parse_and_check(name_mismatch).unwrap_err();
    assert!(format!("{}", err).contains("Rule 5: Local #var"));

    let out_of_range = r#"<?php
function f(): void {
    #var $x: u8
    $x: int = 300;
}
"#;
    let err2 = parse_and_check(out_of_range).unwrap_err();
    assert!(format!("{}", err2).contains("out of range"));
}

#[test]
fn test_interface_contract_variance_rules() {
    // Valid: param contravariant (u8 -> u16), return covariant (u16 -> u8), throws subset
    let valid_iface = r#"<?php
class MyEx extends Exception {}
interface Worker {
    #param $x: u8
    #returns u16
    #throws MyEx
    public function work($x: int): int;
}
class FastWorker implements Worker {
    #param $x: u16
    #returns u8
    #throws none
    public function work($x: int): int {
        return 1;
    }
}
"#;
    parse_and_check(valid_iface).expect("valid interface contract variance should pass");

    // Invalid: narrower param (u16 -> u8)
    let invalid_param = r#"<?php
interface Worker {
    #param $x: u16
    #returns u16
    public function work($x: int): int;
}
class BadWorker implements Worker {
    #param $x: u8
    #returns u16
    public function work($x: int): int {
        return 1;
    }
}
"#;
    assert!(parse_and_check(invalid_param).is_err());

    // Invalid: wider return (u8 -> u16)
    let invalid_ret = r#"<?php
interface Worker {
    #param $x: u8
    #returns u8
    public function work($x: int): int;
}
class BadWorker implements Worker {
    #param $x: u8
    #returns u16
    public function work($x: int): int {
        return 1;
    }
}
"#;
    assert!(parse_and_check(invalid_ret).is_err());

    // Invalid: throws not a subset (#throws none vs #throws MyEx)
    let invalid_throws = r#"<?php
class MyEx extends Exception {}
interface Worker {
    #param $x: u8
    #returns u8
    #throws none
    public function work($x: int): int;
}
class BadWorker implements Worker {
    #param $x: u8
    #returns u8
    #throws MyEx
    public function work($x: int): int {
        throw new MyEx("fail");
    }
}
"#;
    assert!(parse_and_check(invalid_throws).is_err());
}

#[test]
fn test_ast_attaches_contract_to_function_and_vardecl() {
    let code = r#"<?php
#param $a: u8
#returns u8
function f($a: int): int {
    #var $v: u16
    $v: int = 5;
    return $a;
}
"#;
    let prog = parse(code).unwrap();
    if let StmtKind::FunctionDecl(f) = &prog.statements[0].kind {
        assert!(f.contract.is_some());
        let body = f.body.as_ref().unwrap();
        if let StmtKind::VarDecl { contract, .. } = &body[0].kind {
            assert!(contract.is_some());
        } else {
            panic!("expected VarDecl");
        }
    } else {
        panic!("expected FunctionDecl");
    }
}

#[test]
fn test_regular_code_collection_keywords_and_reject_generics() {
    // list, dict, set, hashMap, array, int (i64), float (f64) are supported in regular code
    let valid = r#"<?php
#param $a: list<u8>
#param $b: map<string, i64>
#param $c: map<string, f64>
#param $d: list<u8>
#param $e: map<string, u8>
#returns i64
function process($a: list, $b: dict, $c: hashMap, $d: set, $e: array): int {
    $local_list: list = [];
    $local_dict: dict = [];
    $local_set: set = [];
    $local_map: hashMap = [];
    $local_int: int = 10;
    $local_float: float = 1.5;
    return $local_int;
}
"#;
    parse_and_check(valid).expect("list, dict, set, hashMap, array, int, float should work in regular code");

    // Complex types with <> are rejected in regular code (vars and function params/returns)
    for bad in [
        "<?php\n$x: list<int> = [];\n",
        "<?php\n$x: dict<string> = [];\n",
        "<?php\n$x: set<int> = [];\n",
        "<?php\n$x: hashMap<string, int> = [];\n",
        "<?php\n$x: array<int> = [];\n",
        "<?php\nfunction f($x: dict<string>): void {}\n",
        "<?php\nfunction f($x: hashMap<string, int>): void {}\n",
        "<?php\nfunction f(): list<int> { return []; }\n",
    ] {
        assert!(
            parse(bad).is_err(),
            "Generic <> syntax must be rejected in regular code: {}",
            bad
        );
    }
}

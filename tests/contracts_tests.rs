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

#[test]
fn test_bytes_and_rune_contracts_and_indexing() {
    let valid = r#"<?php
#param $raw: bytes
#param $ch: rune
#param $runes: list<rune>
#returns u8 | null
function inspect($raw: bytes, $ch: rune, $runes: list): int | null {
    #var $buf: bytes
    $buf: bytes = byte("AB\x00");
    #var $items: list<rune>
    $items: list = [rune("a"), $ch];
    return $raw[0];
}
"#;
    let typed = parse_and_check(valid).expect("bytes and rune contracts should pass type checking");
    let module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(true)
        .lower_program(&typed.program)
        .expect("IR lowering should succeed");
    let mut vm = VM::new(module, false);
    vm.run().expect("VM execution should succeed");

    // Strict separation: bytes contract must not refine string, and rune must not refine string
    let bad_bytes_on_string = r#"<?php
#param $s: bytes
function f($s: string): void {}
"#;
    assert!(
        parse_and_check(bad_bytes_on_string).is_err(),
        "bytes contract must not refine string parameter"
    );

    let bad_rune_on_string = r#"<?php
#param $r: rune
function f($r: string): void {}
"#;
    assert!(
        parse_and_check(bad_rune_on_string).is_err(),
        "rune contract must not refine string parameter"
    );
}

#[test]
fn test_runtime_contract_guard_for_bytes_and_rune() {
    let ok_code = r#"<?php
#param $raw: bytes
#param $ch: rune
#returns u8
function first_byte($raw: bytes, $ch: rune): int {
    return $raw[0];
}
return first_byte(byte("\x2A\x00"), rune("x"));
"#;
    let typed = parse_and_check(ok_code).unwrap();
    let module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(true)
        .lower_program(&typed.program)
        .unwrap();
    let mut vm = VM::new(module, false);
    let res = vm.run().unwrap();
    assert_eq!(res.to_i64(), Some(42));

    let bad_runtime = r#"<?php
#param $raw: bytes
#returns bytes
function take_bytes($raw: mixed): mixed {
    return $raw;
}
$r = take_bytes("not-bytes");
"#;
    let typed_bad = parse_and_check(bad_runtime).unwrap();
    let module_bad = IrLowerer::new(Some(&typed_bad.type_info))
        .with_contract_guards(true)
        .lower_program(&typed_bad.program)
        .unwrap();
    let mut vm_bad = VM::new(module_bad, false);
    let err = vm_bad
        .run()
        .expect_err("passing string to #param bytes should fail at runtime");
    let msg = format!("{}", err);
    assert!(
        msg.contains("bytes") || msg.contains("TypeContractViolation") || msg.contains("contract"),
        "unexpected error: {}",
        msg
    );
}

#[test]
fn test_string_subtype_contracts_and_variance() {
    let valid = r#"<?php
interface Codec {
    #param $code: string<ascii, len 2..8>
    #returns string<utf8, nonempty>
    public function encode($code: string): string;
}

class Utf8Codec implements Codec {
    #param $code: string<utf8>
    #returns string<ascii, nonempty>
    public function encode($code: string): string {
        #var $tag: string<ascii, max 23>
        $tag: string = "OK";
        return $tag;
    }
}
"#;
    parse_and_check(valid).expect("ascii <: utf8 covariance/contravariance should pass");

    // Reversed return variance: interface promises ascii, impl returns utf8 -> error
    let bad_variance = r#"<?php
interface StrictCodec {
    #returns string<ascii>
    public function tag(): string;
}

class LooseCodec implements StrictCodec {
    #returns string<utf8>
    public function tag(): string {
        return "hi";
    }
}
"#;
    assert!(
        parse_and_check(bad_variance).is_err(),
        "utf8 return cannot satisfy ascii interface contract"
    );

    // Disjoint encoding: sjis cannot satisfy utf8
    let bad_disjoint = r#"<?php
interface TextSink {
    #param $s: string<utf8>
    public function write($s: string): void;
}

class SjisSink implements TextSink {
    #param $s: string<sjis>
    public function write($s: string): void {}
}
"#;
    assert!(
        parse_and_check(bad_disjoint).is_err(),
        "sjis and utf8 are disjoint encodings"
    );
}

#[test]
fn test_string_concat_lattice_and_literal_checks() {
    let ok_concat = r#"<?php
#param $a: string<ascii>
#param $b: string<ascii>
#returns string<ascii>
function join_ascii($a: string, $b: string): string {
    return $a + ":" + $b;
}

#param $a: string<ascii>
#param $b: string<utf8>
#returns string<utf8>
function join_utf8($a: string, $b: string): string {
    return $a + $b;
}
"#;
    parse_and_check(ok_concat).expect("ascii.ascii -> ascii and ascii.utf8 -> utf8 should pass");

    // Disjoint concat: sjis + utf8 -> compile error
    let bad_concat = r#"<?php
#param $a: string<sjis>
#param $b: string<utf8>
#returns string<sjis>
function bad_join($a: string, $b: string): string {
    return $a + $b;
}
"#;
    assert!(
        parse_and_check(bad_concat).is_err(),
        "sjis . utf8 concatenation must fail"
    );

    // Literal violating ascii / nonempty / max N
    for bad_lit in [
        "<?php\n#param $s: string<ascii>\nfunction f($s: string): void {}\nf(\"あ\");\n",
        "<?php\n#param $s: string<nonempty>\nfunction f($s: string): void {}\nf(\"\");\n",
        "<?php\n#param $s: string<ascii, max 3>\nfunction f($s: string): void {}\nf(\"abcd\");\n",
    ] {
        assert!(
            parse_and_check(bad_lit).is_err(),
            "Invalid literal for string contract must fail: {}",
            bad_lit
        );
    }
}

#[test]
fn test_string_flow_narrowing_and_runtime_guards() {
    let ok_flow = r#"<?php
#param $s: string<utf8>
#returns string<ascii>
function to_ascii_or_default($s: string): string {
    if (!Str::isAscii($s)) {
        return "DEFAULT";
    }
    return $s;
}

#param $s: string<utf8>
#returns bool
function check_both($s: string): bool {
    if (Str::isAscii($s)) {
        return true;
    }
    return false;
}

return to_ascii_or_default("hello");
"#;
    let typed = parse_and_check(ok_flow).expect("Str::isAscii flow narrowing should pass");
    let module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(true)
        .lower_program(&typed.program)
        .unwrap();
    let mut vm = VM::new(module, false);
    let res = vm.run().unwrap();
    assert_eq!(res.to_php_string(), "hello");

    // Runtime guard rejects non-ASCII passed to string<ascii, max 5>
    let bad_runtime_ascii = r#"<?php
#param $code: string<ascii, max 5>
#returns string<ascii, max 5>
function accept_code($code: string): string {
    return $code;
}
$dyn: string = "あいう";
return accept_code($dyn);
"#;
    let typed_bad = parse_and_check(bad_runtime_ascii).unwrap();
    let module_bad = IrLowerer::new(Some(&typed_bad.type_info))
        .with_contract_guards(true)
        .lower_program(&typed_bad.program)
        .unwrap();
    let mut vm_bad = VM::new(module_bad, false);
    let err = vm_bad
        .run()
        .expect_err("non-ASCII runtime value must fail string<ascii> contract guard");
    let msg = format!("{}", err);
    assert!(
        msg.contains("ascii") || msg.contains("TypeContractViolation") || msg.contains("contract"),
        "unexpected error: {}",
        msg
    );
}

#[test]
fn test_sso_ascii_fast_paths_and_profiler_stats() {
    use rhp::ast::contract::StringEncoding;
    use rhp::type_system::contracts::StringProfileStats;
    use rhp::vm::value::{PhpValue, RhpString};

    // 1. SSO: <= 23 bytes inline (zero heap), > 23 bytes heap
    let inline_23 = RhpString::from_str("12345678901234567890123");
    assert_eq!(inline_23.len(), 23);
    assert!(inline_23.is_inline(), "23-byte string must be SSO inline");
    assert_eq!(inline_23.strong_count(), 1);

    let heap_24 = RhpString::from_str("123456789012345678901234");
    assert_eq!(heap_24.len(), 24);
    assert!(!heap_24.is_inline(), "24-byte string must spill to heap");

    let val = PhpValue::string("OK");
    assert_eq!(val.to_php_string(), "OK");

    // 2. O(1) ASCII indexing + length/runeLen via VM
    let code = r#"<?php
#param $code: string<ascii, max 23>
#returns string<ascii>
function pick_char($code: string): string {
    if ($code->length() == 5 && $code->runeLen() == 5) {
        return $code[1];
    }
    return "";
}
return pick_char("ALPHA");
"#;
    let typed = parse_and_check(code).unwrap();
    let module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(true)
        .lower_program(&typed.program)
        .unwrap();
    let mut vm = VM::new(module, false);
    let res = vm.run().unwrap();
    assert_eq!(res.to_php_string(), "L");

    // 3. Profiler observation -> contract suggestion
    let mut stats = StringProfileStats::new();
    stats.observe("US");
    stats.observe("IN");
    stats.observe("JP");
    let suggested = stats.suggest_contract().unwrap();
    assert_eq!(suggested.encoding, StringEncoding::Ascii);
    assert_eq!(suggested.min_len, Some(1));
    assert_eq!(suggested.max_len, Some(2));
}

#[test]
fn test_const_contract_valid_and_array_inner_mutation() {
    let code = r#"<?php
#const $limit: u16
$limit: int = 100;

#const $items: list<int>
$items: array = [1, 2, 3];
$items[0] = 99;
$items[] = 4;
return $items[0] + $items[3] + $limit;
"#;

    let typed = parse_and_check(code).expect("valid #const and inner array mutation should pass");
    let json = typed.program.contracts_to_json();
    assert!(json.contains("\"kind\":\"const\""));

    let module = IrLowerer::new(Some(&typed.type_info))
        .with_contract_guards(true)
        .lower_program(&typed.program)
        .unwrap();
    let mut vm = VM::new(module, false);
    let res = vm.run().unwrap();
    assert_eq!(res, rhp::vm::value::PhpValue::Int(203));
}

#[test]
fn test_const_contract_rejects_reassignment_and_mutation_of_binding() {
    let cases = [
        // Direct reassignment
        r#"<?php
#const $x: int
$x: int = 10;
$x = 20;
"#,
        // Compound assignment
        r#"<?php
#const $x: int
$x: int = 10;
$x += 5;
"#,
        // Postfix increment
        r#"<?php
#const $x: int
$x: int = 10;
$x++;
"#,
        // Redeclaration
        r#"<?php
#const $x: int
$x: int = 10;
$x: int = 20;
"#,
        // Destructuring reassignment
        r#"<?php
#const $x: int
$x: int = 10;
[$x] = [20];
"#,
        // Unset
        r#"<?php
#const $x: int
$x: int = 10;
unset($x);
"#,
        // Array variable reassignment (binding itself cannot change)
        r#"<?php
#const $arr: list<int>
$arr: array = [1, 2];
$arr = [3, 4];
"#,
    ];

    for (idx, code) in cases.iter().enumerate() {
        let err = match parse_and_check(code) {
            Err(e) => e,
            Ok(_) => panic!("case {} unexpectedly succeeded", idx),
        };
        let msg = format!("{}", err);
        assert!(
            msg.contains("Rule 6: Local #const"),
            "case {} unexpected error: {}",
            idx,
            msg
        );
    }
}

#[test]
fn test_const_contract_validation_and_formatter() {
    // Uninitialized #const
    let uninit = r#"<?php
#const $x: int
$x: int;
"#;
    let err = parse_and_check(uninit).unwrap_err();
    assert!(format!("{}", err).contains("must be initialized"));

    // Name mismatch
    let mismatch = r#"<?php
#const $other: u8
$x: int = 10;
"#;
    let err2 = parse_and_check(mismatch).unwrap_err();
    assert!(format!("{}", err2).contains("Rule 6: Local #const"));

    // Out-of-range sized scalar
    let out_of_range = r#"<?php
#const $x: u8
$x: int = 300;
"#;
    let err3 = parse_and_check(out_of_range).unwrap_err();
    assert!(format!("{}", err3).contains("out of range"));

    // Detached #const (blank line)
    let detached = r#"<?php
#const $x: int

$x: int = 10;
"#;
    assert!(parse(detached).is_err());

    // Formatter canonicalization
    let unformatted = r#"<?php
function f(): void {
    #const   $limit :  u16
    $limit: int = 10;
}
"#;
    let formatted = format_source(unformatted);
    assert!(formatted.contains("    #const $limit: u16\n"));
}





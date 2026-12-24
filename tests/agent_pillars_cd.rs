use rhp::diagnostic::{
    apply_machine_applicable_fixes, inspect_path, run_tests_path, Applicability, Diagnostic,
    DiagnosticEdit, DiagnosticLevel, DiagnosticSpan, DiagnosticSuggestion, EditPosition, Position,
};
use rhp::lexer::Lexer;
use rhp::parser::Parser;
use rhp::type_system::{RhpType, TypeChecker, TypeErrorKind};
use rhp::vm::run_source;

fn typecheck(src: &str) -> Result<rhp::type_system::TypeCheckResult, rhp::type_system::TypeError> {
    let tokens = Lexer::tokenize_with_file_id(src, 0).expect("lex failed");
    let mut parser = Parser::new(tokens, 0);
    let program = parser.parse_program().expect("parse failed");
    TypeChecker::new().check_program(&program)
}

#[test]
fn pure_function_allows_pure_calls_and_rejects_io() {
    let ok_src = r#"<?php
#pure
#param $x: int
#returns int
function addOne($x: int): int {
    return $x + 1;
}

#pure
#param $x: int
#returns int
function addTwo($x: int): int {
    return addOne($x) + 1;
}
"#;
    assert!(typecheck(ok_src).is_ok());

    let bad_src = r#"<?php
#pure
#param $s: string
#returns void
function badPrint($s: string) {
    println($s);
}
"#;
    let err = typecheck(bad_src).expect_err("expected EffectNotAllowed");
    assert!(
        matches!(err.kind, TypeErrorKind::EffectNotAllowed { ref effect, .. } if effect == "io"),
        "unexpected error: {:?}",
        err
    );
}

#[test]
fn effects_contract_allows_declared_effects_and_rejects_others() {
    let ok_src = r#"<?php
#effects(io, db)
#param $msg: string
#returns void
function logAndQuery($msg: string) {
    println($msg);
    Log::info($msg);
}
"#;
    assert!(typecheck(ok_src).is_ok());

    let bad_src = r#"<?php
#effects(io)
#returns string
function fetchSomething(): string {
    $res = HTTP::get("https://example.com");
    return $res->body();
}
"#;
    let err = typecheck(bad_src).expect_err("expected EffectNotAllowed for net");
    assert!(
        matches!(err.kind, TypeErrorKind::EffectNotAllowed { ref effect, .. } if effect == "net"),
        "unexpected error: {:?}",
        err
    );
}

#[test]
fn compiler_distinguishes_pure_vs_impure_closures() {
    let src = r#"<?php
#pure
#returns int
function runPure(): int {
    $pureFn = fn($x: int): int => $x * 2;
    return $pureFn(21);
}
"#;
    let res = typecheck(src).expect("pure closure in #pure should succeed");
    assert!(res.functions.contains_key("runPure"));

    let impure_in_pure = r#"<?php
#pure
#returns void
function runImpure() {
    $impureFn = function($x: int): int {
        println($x);
        return $x;
    };
    $impureFn(5);
}
"#;
    let err = typecheck(impure_in_pure).expect_err("impure closure in #pure should fail");
    assert!(
        matches!(
            err.kind,
            TypeErrorKind::EffectNotAllowed { .. } | TypeErrorKind::ImpureClosureInPureContext { .. }
        ),
        "unexpected error: {:?}",
        err
    );
}

#[test]
fn pure_vs_impure_closure_type_is_recorded() {
    let src = r#"<?php
$pure = fn($x: int): int => $x + 1;
$impure = function($x: int): int {
    println($x);
    return $x;
};
"#;
    let res = typecheck(src).expect("top-level closures should typecheck");
    match res.top_level_inferences.get("$pure") {
        Some(RhpType::Callable {
            effects: Some(effs),
            ..
        }) => assert!(effs.is_empty(), "expected pure closure, got {:?}", effs),
        other => panic!("unexpected $pure type: {:?}", other),
    }
    match res.top_level_inferences.get("$impure") {
        Some(RhpType::Callable {
            effects: Some(effs),
            ..
        }) => assert!(effs.contains(&"io".to_string()), "expected io effect, got {:?}", effs),
        other => panic!("unexpected $impure type: {:?}", other),
    }
}

#[test]
fn colocated_test_blocks_are_skipped_at_runtime_and_run_by_test_runner() {
    let dir = std::env::temp_dir().join("rhp_test_pillar_c");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("sample.rhp");

    let src = r#"<?php
#pure
#param $n: int
#returns int
function double($n: int): int {
    return $n * 2;
}

test "double works" {
    if (double(21) != 42) {
        throw new Exception("math broke");
    }
}

test "intentional failure" {
    throw new Exception("boom");
}

return double(5);
"#;
    std::fs::write(&file, src).unwrap();

    // Normal runtime skips test blocks and returns 10
    let val = run_source(src).expect("normal execution should skip test blocks");
    assert_eq!(val.to_string(), "10");

    // Inspect captures functions, pure flag, and colocated tests
    let inspect = inspect_path(&file).expect("inspect failed");
    assert_eq!(inspect.functions.len(), 1);
    assert_eq!(inspect.functions[0].name, "double");
    assert_eq!(inspect.functions[0].pure, Some(true));
    assert_eq!(inspect.tests.len(), 2);

    // Test runner executes both colocated test blocks
    let report = run_tests_path(&file).expect("test runner failed");
    assert_eq!(report.total, 2);
    assert_eq!(report.passed, 1);
    assert_eq!(report.failed, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_fix_applies_machine_applicable_edits() {
    let dir = std::env::temp_dir().join("rhp_fix_pillar_c");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("fixme.rhp");
    std::fs::write(&file, "<?rhp\n$x = 1;\n").unwrap();

    let pos = Position::new(2, 1, 6);
    let diag = Diagnostic {
        level: DiagnosticLevel::Warning,
        code: "RHP0999".to_string(),
        message: "Add type".to_string(),
        span: DiagnosticSpan {
            file: file.to_string_lossy().to_string(),
            start: pos,
            end: pos,
        },
        found: None,
        expected: None,
        labels: Vec::new(),
        snippet: Vec::new(),
        suggestions: vec![DiagnosticSuggestion {
            message: "Prefix with int".to_string(),
            applicability: Applicability::MachineApplicable,
            edits: vec![DiagnosticEdit {
                start: EditPosition::with_byte(2, 1, 6),
                end: EditPosition::with_byte(2, 1, 6),
                replacement: "int ".to_string(),
            }],
        }],
        explain: "rhp explain RHP0999".to_string(),
        rendered: None,
        caused_by: None,
    };

    let applied = apply_machine_applicable_fixes(&[diag]).expect("apply fixes failed");
    assert_eq!(applied, 1);
    let updated = std::fs::read_to_string(&file).unwrap();
    assert_eq!(updated, "<?rhp\nint $x = 1;\n");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pillar_a_canonical_method_and_facade_lint_and_fix() {
    let src = r#"<?php
$a = strtolower($name);
$b = strtolower(123);
$c = string($name)->lowerCase();
$d = json_encode($data);
$e = array_map($fn, $items);
$f = abs(-5);
"#;

    rhp::parser::parse(src).expect("parse should succeed");
    let issues = rhp::lint::rules::check_lint_rules(src, "test.rhp");
    let codes: Vec<&str> = issues.iter().map(|i| i.code.as_str()).collect();
    assert!(codes.contains(&"canonical-method-call"), "codes: {:?}", codes);
    assert!(codes.contains(&"canonical-facade-call"), "codes: {:?}", codes);

    let fixed = rhp::lint::rules::fix_lint_rules(src);
    assert!(fixed.contains("$name->lowerCase()"), "fixed:\n{}", fixed);
    assert!(fixed.contains("string(123)->lowerCase()"), "fixed:\n{}", fixed);
    assert!(fixed.contains("string($name)->lowerCase()"), "fixed:\n{}", fixed);
    assert!(fixed.contains("Json::encode($data)"), "fixed:\n{}", fixed);
    assert!(fixed.contains("$items->map($fn)"), "fixed:\n{}", fixed);
    assert!(fixed.contains("Math::abs(-5)"), "fixed:\n{}", fixed);
}


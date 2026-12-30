use rhp::lint::{lint_source_with_options, migrate_source, LintOptions};
use rhp::parser::parse;
use rhp::{run_source_with_vm, PhpValue};

#[test]
fn test_fun_declarations_and_class_methods() {
    let source = r#"
        fun add($a: int, $b: int) -> int {
            return $a + $b;
        }

        class Multiplier {
            private $factor: int;

            public fun __construct($factor: int) {
                $this.factor = $factor;
            }

            public fun apply($x: int) -> int {
                return $this.double($x) * $this.factor;
            }

            private fun double($v: int) -> int {
                return $v * 2;
            }
        }

        $m = new Multiplier(3);
        $res = add(4, $m.apply(5));
    "#;

    let (vm, _) = run_source_with_vm(source).expect("Execution should succeed");
    assert_eq!(vm.get_main_variable("$res"), Some(&PhpValue::Int(34)));
}

#[test]
fn test_fn_block_closure_and_auto_capture() {
    let source = r#"
        $offset = 7;
        $calc = fn($x: int) -> int {
            $doubled = $x * 2;
            return $doubled + $offset;
        };
        $res = $calc(10);
    "#;

    let (vm, _) = run_source_with_vm(source).expect("Execution should succeed");
    assert_eq!(vm.get_main_variable("$res"), Some(&PhpValue::Int(27)));
}

#[test]
fn test_fn_arrow_shorthand_and_multi_param() {
    let source = r#"
        $double = fn $x => $x * 2;
        $mul = fn($x, $y) => $x * $y;
        $a = $double(6);
        $b = $mul(3, 5);
    "#;

    let (vm, _) = run_source_with_vm(source).expect("Execution should succeed");
    assert_eq!(vm.get_main_variable("$a"), Some(&PhpValue::Int(12)));
    assert_eq!(vm.get_main_variable("$b"), Some(&PhpValue::Int(15)));
}

#[test]
fn test_function_keyword_is_hard_rejected() {
    assert!(parse("function foo() { return 1; }").is_err());
    assert!(parse("class A { public function bar() {} }").is_err());
    assert!(parse("$f = function($x) { return $x; };").is_err());
    assert!(parse("$f = static function($x) { return $x; };").is_err());
    assert!(parse("use function Foo\\bar;").is_err());
}

#[test]
fn test_linter_and_formatter_normalize_arrow_fn_parens() {
    let src = "$double = fn $x => $x * 2;\n";

    let check_res = lint_source_with_options(
        src,
        "test.rhp",
        LintOptions {
            fix: false,
            case_change: false,
            stream: false,
        },
    );
    assert!(
        check_res.issues.iter().any(|i| i.code == "arrow-fn-parens"),
        "Expected arrow-fn-parens lint issue, got: {:?}",
        check_res.issues
    );

    let fix_res = lint_source_with_options(
        src,
        "test.rhp",
        LintOptions {
            fix: true,
            case_change: false,
            stream: false,
        },
    );
    assert!(fix_res.formatted_content.contains("fn($x) => $x * 2"));
}

#[test]
fn test_migrate_replaces_function_with_fun_and_fn_and_strips_use() {
    let php_src = r#"<?php
use function App\Helpers\formatDate;

function greet(string $name) -> string {
    return "Hi " . $name;
}

class Service {
    public function run(int $x) -> int {
        $factor = 2;
        $cb = function(int $n) use ($factor) -> int {
            return $n * $factor;
        };
        return $cb($x);
    }
}
"#;

    let sc_res = rhp::migrate::migrate_source_with_options(
        php_src,
        "service.php",
        rhp::migrate::MigrateOptions {
            syntax_change: true,
            ..Default::default()
        },
    );
    let res = migrate_source(&sc_res.migrated_content, "service.php");
    assert!(res.modified);
    assert!(res.function_keyword_count >= 4);
    assert!(res.migrated_content.contains("use fun App\\Helpers\\formatDate;"));
    assert!(res.migrated_content.contains("fun greet("));
    assert!(res.migrated_content.contains("public fun run("));
    assert!(res.migrated_content.contains("fn($n: int) -> int {"));
    assert!(!res.migrated_content.contains("use ($factor)"));
    assert!(!res.migrated_content.contains("function"));

    // Verify migrated code parses cleanly in RHP
    parse(&res.migrated_content).expect("Migrated RHP code should parse cleanly");
}

#[test]
fn test_migrate_warns_on_by_ref_use_capture() {
    let php_src = r#"<?php
$count = 0;
$inc = function() use (&$count) {
    return $count;
};
"#;

    let res = migrate_source(php_src, "ref.php");
    assert!(res.migrated_content.contains("fn() {"));
    assert!(!res.migrated_content.contains("use (&$count)"));
    assert!(
        res.warnings
            .iter()
            .any(|w| w.contains("by-reference capture is not supported")),
        "Expected warning for use (&$count), got: {:?}",
        res.warnings
    );
}

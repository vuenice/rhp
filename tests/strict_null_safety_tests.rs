use rhp::run_source;

#[test]
fn test_option_a_prefix_nullable_and_reject_unsafe_member_access() {
    let ok_src = r#"
        class Address {
            public $city: string = "Unknown";
        }
        class User {
            public $name: string;
            public $address: ?Address = null;
            public function __construct($name: string) {
                $this->name = $name;
            }
        }

        function greet($user: ?User): string {
            if ($user == null) {
                return "Guest";
            }
            return $user->name;
        }

        function city($user: ?User): string {
            return $user?->address?->city ?? "Unknown";
        }

        $g1 = greet(null);
        $g2 = greet(new User("Alice"));
        $c1 = city(null);
        $c2 = city(new User("Bob"));
    "#;
    let res = run_source(ok_src);
    assert!(res.is_ok(), "Expected valid null-safe code to pass, got: {:?}", res);

    // Unsafe `->` on nullable `?User` must be a compile error
    let unsafe_src = r#"
        class User {
            public $name: string = "Alice";
        }
        function greet($user: ?User): string {
            return $user->name;
        }
    "#;
    let err = run_source(unsafe_src).expect_err("Expected compile error for -> on ?User");
    assert!(
        format!("{:?}", err).contains("NullableMemberAccess"),
        "Expected NullableMemberAccess, got: {:?}",
        err
    );
}

#[test]
fn test_no_implicit_null_coercion() {
    let cases = [
        ("return \"hi \" + $x;", "concat"),
        ("return \"hi {$x}\";", "interpolation"),
        ("return int($x);", "cast to int"),
    ];

    for (body, label) in cases {
        let src = format!(
            "function f($x: ?string): int|string {{ {body} }}"
        );
        let err = run_source(&src).expect_err(&format!("Expected NullCoercionForbidden for {label}"));
        assert!(
            format!("{:?}", err).contains("NullCoercionForbidden"),
            "Expected NullCoercionForbidden for {label}, got: {:?}",
            err
        );
    }
}

#[test]
fn test_truthiness_zero_string_and_if_narrowing() {
    // "0" must be truthy (only "" and 0 are falsy), and if ($x) / if (!$x) must narrow ?string -> string
    let ok_src = r#"
        function checkStr($x: ?string): string {
            if (!$x) {
                return "empty-or-null";
            }
            return "val:" + $x;
        }
        function checkTruthy($x: ?string): string {
            if ($x) {
                return $x;
            }
            return "falsy";
        }
        function castStr($x: ?string): string {
            return string($x);
        }
        $a = checkStr("0");
        $b = checkStr("");
        $c = checkStr(null);
        $d = checkTruthy("0");
        $e = bool("0");
        $f = castStr(null);
        $g = castStr("ok");
    "#;
    let res = run_source(ok_src);
    assert!(res.is_ok(), "Expected if ($x) / if (!$x), string($x), and \"0\" truthiness to work: {:?}", res);
    // Verify "0" was NOT treated as falsy and string(null) == ""
    let (vm, _) = rhp::run_source_with_vm(ok_src).unwrap();
    assert_eq!(vm.get_main_variable("$a").unwrap().to_php_string(), "val:0");
    assert_eq!(vm.get_main_variable("$b").unwrap().to_php_string(), "empty-or-null");
    assert_eq!(vm.get_main_variable("$c").unwrap().to_php_string(), "empty-or-null");
    assert_eq!(vm.get_main_variable("$d").unwrap().to_php_string(), "0");
    assert_eq!(vm.get_main_variable("$e").unwrap(), &rhp::vm::PhpValue::Bool(true));
    assert_eq!(vm.get_main_variable("$f").unwrap().to_php_string(), "");
    assert_eq!(vm.get_main_variable("$g").unwrap().to_php_string(), "ok");
}

#[test]
fn test_flow_narrowing_readonly_vs_mutable_properties() {
    let readonly_ok = r#"
        class User {
            public $name: string = "Alice";
        }
        class Holder {
            public readonly $user: ?User;
            public function __construct($user: ?User) {
                $this->user = $user;
            }
            public function getName(): string {
                if ($this->user == null) {
                    return "Guest";
                }
                return $this->user->name;
            }
        }
        $h = new Holder(new User());
        $n = $h->getName();
    "#;
    let res = run_source(readonly_ok);
    assert!(
        res.is_ok(),
        "Readonly property should narrow after == null early return: {:?}",
        res
    );

    let mutable_err = r#"
        class User {
            public $name: string = "Alice";
        }
        class Holder {
            public $user: ?User;
            public function __construct($user: ?User) {
                $this->user = $user;
            }
            public function getName(): string {
                if ($this->user == null) {
                    return "Guest";
                }
                return $this->user->name;
            }
        }
    "#;
    let err = run_source(mutable_err).expect_err("Mutable property must NOT narrow");
    assert!(
        format!("{:?}", err).contains("NullableMemberAccess"),
        "Expected NullableMemberAccess on mutable property, got: {:?}",
        err
    );
}

#[test]
fn test_debug_expect_escape_hatch_and_no_bang_syntax() {
    let ok_src = r#"
        class User {
            public $name: string = "Alice";
        }
        function getName($u: ?User): string {
            Debug::expect($u != null, "authenticated user missing");
            return $u->name;
        }
        $a = getName(new User());
    "#;
    let res = run_source(ok_src);
    assert!(res.is_ok(), "Debug::expect() should narrow $u and succeed: {:?}", res);

    let fail_expect = r#"
        class User {
            public $name: string = "Alice";
        }
        function getName($u: ?User): string {
            Debug::expect($u != null, "missing user record");
            return $u->name;
        }
        getName(null);
    "#;
    let err_expect = run_source(fail_expect).expect_err("Debug::expect(false) must fail the request");
    let msg = format!("{:?}", err_expect);
    assert!(
        msg.contains("NullUnwrapError") && msg.contains("missing user record"),
        "Expected NullUnwrapError with custom reason, got: {}",
        msg
    );

    // Postfix `$u!` syntax must NOT be accepted
    let bang_src = r#"
        function f($u: ?User): string {
            return $u!->name;
        }
    "#;
    assert!(
        run_source(bang_src).is_err(),
        "Postfix $u! syntax should not be accepted"
    );
}

#[test]
fn test_valid_null_coalesce_in_concat_and_interpolation() {
    let ok_src = r#"
        function greet($x: ?string): string {
            $a = "hi " + ($x ?? "");
            $b = "hi {$x ?? ''}";
            return $a + " / " + $b;
        }
        $r1 = greet(null);
        $r2 = greet("Bob");
    "#;
    let res = run_source(ok_src);
    assert!(res.is_ok(), "Expected ?? inside + and interpolation to succeed: {:?}", res);
}

#[test]
fn test_uninitialized_property_rejected() {
    let bad_src = r#"
        class Account {
            public $email: string;
        }
    "#;
    let err = run_source(bad_src).expect_err("Uninitialized non-nullable property must fail");
    assert!(
        format!("{:?}", err).contains("UninitializedProperty"),
        "Expected UninitializedProperty, got: {:?}",
        err
    );
}

#[test]
fn test_dict_indexing_returns_nullable_and_has_distinguishes_missing() {
    // Returning $dict["a"] directly as string (without ?? or narrowing) must fail
    let bad_src = r#"
        function getFirst(): string {
            $d = Arr::dict(["a" => "hello"]);
            return $d["a"];
        }
    "#;
    let err = run_source(bad_src).expect_err("$dict['a'] must return ?string, not string");
    assert!(
        format!("{:?}", err).contains("ReturnTypeMismatch"),
        "Expected ReturnTypeMismatch, got: {:?}",
        err
    );

    // Linter auto-fix appends `?? ""` on `return $d["a"];` in a `: string` function
    let fixed = rhp::lint::rules::fix_lint_rules(bad_src);
    assert!(
        fixed.contains("return $d[\"a\"] ?? \"\";"),
        "Expected linter auto-fix to append ?? \"\", got:\n{}",
        fixed
    );

    // Using ?? and ->has() works and distinguishes missing from null
    let ok_src = r#"
        function lookup($d: Dict, $k: string): mixed {
            if (!$d->has($k)) {
                return "missing";
            }
            return $d[$k] ?? "explicit-null";
        }
        $d = Arr::dict(["present" => null, "name" => "RHP"]);
        $r1 = lookup($d, "absent");
        $r2 = lookup($d, "present");
        $r3 = lookup($d, "name");
    "#;
    let res = run_source(ok_src);
    assert!(
        res.is_ok(),
        "Expected Dict has() + ?? to work cleanly, got: {:?}",
        res
    );
}

#[test]
fn test_mixed_requires_narrowing() {
    let bad_src = r#"
        function len($x: mixed): int {
            return $x + 1;
        }
    "#;
    let err = run_source(bad_src).expect_err("Arithmetic on unnarrowed mixed must fail");
    assert!(
        format!("{:?}", err).contains("MixedRequiresNarrowing"),
        "Expected MixedRequiresNarrowing, got: {:?}",
        err
    );

    let ok_src = r#"
        class Box {
            public $val: int = 42;
        }
        function extract($x: mixed): int {
            if (is_int($x)) {
                return $x + 1;
            }
            if ($x instanceof Box) {
                return $x->val;
            }
            return 0;
        }
        $a = extract(10);
        $b = extract(new Box());
        $c = extract("other");
    "#;
    let res = run_source(ok_src);
    assert!(
        res.is_ok(),
        "Narrowed mixed via is_int() / instanceof must pass, got: {:?}",
        res
    );
}

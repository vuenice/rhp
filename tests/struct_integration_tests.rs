use rhp::parser::parse;
use rhp::type_system::checker::TypeChecker;
use rhp::vm::{run_source_with_vm, PhpValue};

#[test]
fn integration_struct_end_to_end_pipeline() {
    let src = r#"
    #prop age: u8
    #prop tags: list<string>
    struct UserRow {
        id: int,
        name: string,
        email: string?,
        note: any,
        age: int,
        tags: list,
    }

    #param $users: list<UserRow>
    #returns int
    function totalAge($users: list): int {
        $sum = 0;
        foreach ($users as $u) {
            $sum += $u->age;
        }
        return $sum;
    }

    $u1 = UserRow {
        id: 1,
        name: "Alice",
        age: 28,
        tags: ["eng", "rust"],
    };
    $u2: UserRow = [
        'id' => 2,
        'name' => 'Bob',
        'email' => 'bob@example.com',
        'age' => 32,
        'tags' => ['ops'],
    ];
    $u1_older = $u1->with('age' => 29);
    $json = $u2->toJson();
    $u2_rt = UserRow::fromJson($json);
    $d = $u1_older->toDict();
    $u1_rt = UserRow::fromDict($d);

    return [
        'sum' => totalAge([$u1, $u2]),
        'u1_age' => $u1->age,
        'u1_older_age' => $u1_older->age,
        'rt_json' => ($u2 == $u2_rt),
        'rt_dict' => ($u1_older == $u1_rt),
        'email_is_null' => ($u1->email == null),
    ];
    "#;

    let (_, res) = run_source_with_vm(src).expect("integration struct script should run");
    let PhpValue::Dict(d) = res else {
        panic!("expected Dict, got {:?}", res);
    };
    let b = d.borrow();
    assert_eq!(b.get("sum"), Some(&PhpValue::Int(60)));
    assert_eq!(b.get("u1_age"), Some(&PhpValue::Int(28)));
    assert_eq!(b.get("u1_older_age"), Some(&PhpValue::Int(29)));
    assert_eq!(b.get("rt_json"), Some(&PhpValue::Bool(true)));
    assert_eq!(b.get("rt_dict"), Some(&PhpValue::Bool(true)));
    assert_eq!(b.get("email_is_null"), Some(&PhpValue::Bool(true)));
}

#[test]
fn integration_struct_compile_time_rejections() {
    let bad_behavior = parse("struct Bad { public function x(): void {} }")
        .expect_err("should reject methods on struct");
    assert!(bad_behavior
        .to_string()
        .contains("struct cannot have behavior, use class."));

    let prog = parse("struct S { a: int }\n$s = S { a: 1 };\n$s->a = 2;").unwrap();
    let err = TypeChecker::new()
        .check_program(&prog)
        .expect_err("should reject mutation");
    assert!(err.to_string().contains("Cannot mutate field 'a'"));
}

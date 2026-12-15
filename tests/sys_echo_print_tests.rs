use rhp::vm::run_source_with_vm;

#[test]
fn test_print_and_println_formatting_examples() {
    let source1 = r#"
        println("{:.2}", 3.141592);
    "#;
    let (vm1, _) = run_source_with_vm(source1).expect("println float precision should succeed");
    assert_eq!(vm1.output(), "3.14\n");

    let source1_print = r#"
        print("{:.2}", 3.141592);
    "#;
    let (vm1_print, _) = run_source_with_vm(source1_print).expect("print float precision should succeed");
    assert_eq!(vm1_print.output(), "3.14");

    let source2 = r#"
        println("{:05}", 42);
    "#;
    let (vm2, _) = run_source_with_vm(source2).expect("println zero padding should succeed");
    assert_eq!(vm2.output(), "00042\n");

    let source2_print = r#"
        print("{:05}", 42);
    "#;
    let (vm2_print, _) = run_source_with_vm(source2_print).expect("print zero padding should succeed");
    assert_eq!(vm2_print.output(), "00042");

    let source3 = r#"
        println("{:x}", 255);
    "#;
    let (vm3, _) = run_source_with_vm(source3).expect("println hex should succeed");
    assert_eq!(vm3.output(), "ff\n");

    let source3_print = r#"
        print("{:x}", 255);
    "#;
    let (vm3_print, _) = run_source_with_vm(source3_print).expect("print hex should succeed");
    assert_eq!(vm3_print.output(), "ff");

    let source4 = r#"
        println("{:b}", 5);
    "#;
    let (vm4, _) = run_source_with_vm(source4).expect("println binary should succeed");
    assert_eq!(vm4.output(), "101\n");

    let source4_print = r#"
        print("{:b}", 5);
    "#;
    let (vm4_print, _) = run_source_with_vm(source4_print).expect("print binary should succeed");
    assert_eq!(vm4_print.output(), "101");

    let source5 = r#"
        println("Age: {}, Name: {}", 30, "Bob");
    "#;
    let (vm5, _) = run_source_with_vm(source5).expect("println multi-arg should succeed");
    assert_eq!(vm5.output(), "Age: 30, Name: Bob\n");

    let source5_print = r#"
        print("Age: {}, Name: {}", 30, "Bob");
    "#;
    let (vm5_print, _) = run_source_with_vm(source5_print).expect("print multi-arg should succeed");
    assert_eq!(vm5_print.output(), "Age: 30, Name: Bob");
}

#[test]
fn test_print_and_println_calls() {
    let source = r#"
        println("Age: {}, Name: {}", 30, "Bob");
        println("{:.2}", 3.141592);
        println("{:05}", 42);
        println("{:x}", 255);
        println("{:b}", 5);
        print("Same line: {}", 123);
        print(" -- continuing same line");
        println("");
    "#;
    let (vm, _) = run_source_with_vm(source).expect("print and println should succeed");
    let expected = concat!(
        "Age: 30, Name: Bob\n",
        "3.14\n",
        "00042\n",
        "ff\n",
        "101\n",
        "Same line: 123 -- continuing same line\n"
    );
    assert_eq!(vm.output(), expected);
}

#[test]
fn test_global_intrinsics_formatting() {
    let source = r#"
        print("Echo function: {}\n", "Works");
        print("Echo statement: {}\n", 99);
        println("Print intrinsic: {}\n", 100);
        println("Println intrinsic: {}", 200);
    "#;
    let (vm, _) = run_source_with_vm(source).expect("Global helpers should succeed");
    let expected = concat!(
        "Echo function: Works\n",
        "Echo statement: 99\n",
        "Print intrinsic: 100\n\n",
        "Println intrinsic: 200\n"
    );
    assert_eq!(vm.output(), expected);
}

#[test]
fn test_print_and_println_contrast() {
    let source = r#"
        print("A");
        print("B");
        print("C");
        println("D");
        println("E");
    "#;
    let (vm, _) = run_source_with_vm(source).expect("print vs println newline contrast should succeed");
    assert_eq!(vm.output(), "ABCD\nE\n");
}

#[test]
fn test_sys_println_does_not_exist() {
    let source = r#"
        Sys::println("This should fail because output lives on Debug");
    "#;
    let res = run_source_with_vm(source);
    assert!(res.is_err(), "Sys::println should not exist");
}

#[test]
fn test_print_r_array_and_dict() {
    let source = r#"
        $data = [
            "name" => "RHP Playground",
            "mode" => "Standalone",
        ];
        print_r($data);
    "#;
    let (vm, _) = run_source_with_vm(source).expect("print_r on dict should succeed");
    let expected = concat!(
        "Array\n",
        "(\n",
        "    [name] => RHP Playground\n",
        "    [mode] => Standalone\n",
        ")\n"
    );
    assert_eq!(vm.output(), expected);

    let source2 = r#"
        $nums = [1, 2, 3];
        print_r($nums);
    "#;
    let (vm2, _) = run_source_with_vm(source2).expect("print_r on array should succeed");
    let expected2 = concat!(
        "Array\n",
        "(\n",
        "    [0] => 1\n",
        "    [1] => 2\n",
        "    [2] => 3\n",
        ")\n"
    );
    let expected2_list = expected2.replace("Array", "Arr::list");
    assert!(
        vm2.output() == expected2 || vm2.output() == expected2_list,
        "unexpected output: {:?}",
        vm2.output()
    );
}

#[test]
fn test_print_r_return_string_flag() {
    let source = r#"
        $data = ["key" => "value"];
        $str = print_r($data, true);
        print($str);
    "#;
    let (vm, _) = run_source_with_vm(source).expect("print_r return flag should succeed");
    let expected = concat!(
        "Array\n",
        "(\n",
        "    [key] => value\n",
        ")"
    );
    assert_eq!(vm.output(), expected);
}

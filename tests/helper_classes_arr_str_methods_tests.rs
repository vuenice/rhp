use rhp::run_source;
use rhp::vm::facade::clear_runtime_closure_macros;
use rhp::vm::value::PhpValue;

#[test]
fn test_arr_check_static_and_instance() {
    clear_runtime_closure_macros();

    let code = r#"
        $arr = [1, 2, 3];
        $list = Arr::list([1, 2, 3]);
        $dict = Arr::dict(['a' => 1, 'b' => 2]);
        $set = Arr::set([10, 20, 30]);
        $map = Arr::hashMap(['k' => 'v']);

        $c_arr = Arr::check($arr);
        $c_list = Arr::check($list);
        $c_dict = Arr::check($dict);
        $c_set = Arr::check($set);
        $c_map = Arr::check($map);

        $c_str = Arr::check("not an array");
        $c_int = Arr::check(42);
        $c_float = Arr::check(3.14);
        $c_null = Arr::check(null);

        // Also test instance calls
        $inst_list = $list->check();
        $inst_dict = $dict->check();
        $inst_set = $set->check();
        $inst_map = $map->check();

        return [
            $c_arr, $c_list, $c_dict, $c_set, $c_map,
            $c_str, $c_int, $c_float, $c_null,
            $inst_list, $inst_dict, $inst_set, $inst_map,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        // True checks:
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(true));
        assert_eq!(b[2], PhpValue::Bool(true));
        assert_eq!(b[3], PhpValue::Bool(true));
        assert_eq!(b[4], PhpValue::Bool(true));
        // False checks:
        assert_eq!(b[5], PhpValue::Bool(false));
        assert_eq!(b[6], PhpValue::Bool(false));
        assert_eq!(b[7], PhpValue::Bool(false));
        assert_eq!(b[8], PhpValue::Bool(false));
        // Instance calls:
        assert_eq!(b[9], PhpValue::Bool(true));
        assert_eq!(b[10], PhpValue::Bool(true));
        assert_eq!(b[11], PhpValue::Bool(true));
        assert_eq!(b[12], PhpValue::Bool(true));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_arr_length_static_and_unstatic() {
    clear_runtime_closure_macros();

    let code = r#"
        $arr = [10, 20, 30, 40];
        $list = Arr::list([1, 2, 3]);
        $dict = Arr::dict(['a' => 1, 'b' => 2, 'c' => 3]);
        $set = Arr::set(['alpha', 'beta']);
        $map = Arr::hashMap(['k1' => 10, 'k2' => 20, 'k3' => 30, 'k4' => 40, 'k5' => 50]);

        // Static Arr::length()
        $len_arr = Arr::length($arr);
        $len_list = Arr::length($list);
        $len_dict = Arr::length($dict);
        $len_set = Arr::length($set);
        $len_map = Arr::length($map);

        // Unstatic ->length()
        $u_list = $list->length();
        $u_dict = $dict->length();
        $u_set = $set->length();
        $u_map = $map->length();

        return [
            $len_arr, $len_list, $len_dict, $len_set, $len_map,
            $u_list, $u_dict, $u_set, $u_map,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert_eq!(b[0], PhpValue::Int(4));
        assert_eq!(b[1], PhpValue::Int(3));
        assert_eq!(b[2], PhpValue::Int(3));
        assert_eq!(b[3], PhpValue::Int(2));
        assert_eq!(b[4], PhpValue::Int(5));
        assert_eq!(b[5], PhpValue::Int(3));
        assert_eq!(b[6], PhpValue::Int(3));
        assert_eq!(b[7], PhpValue::Int(2));
        assert_eq!(b[8], PhpValue::Int(5));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_unstatic_subsets_map_filter_haskey_hasvalue_keys_values() {
    clear_runtime_closure_macros();

    let code = r#"
        // 1. List
        $list = Arr::list([10, 20, 30]);
        $l_mapped = $list->map(fn($n) => $n * 2);
        $l_filtered = $list->filter(fn($n) => $n > 15);
        $l_hasKey0 = $list->hasKey(0);
        $l_hasKey5 = $list->hasKey(5);
        $l_hasVal20 = $list->hasValue(20);
        $l_hasVal99 = $list->hasValue(99);
        $l_keys = $list->keys();
        $l_vals = $list->values();

        // 2. Dict
        $dict = Arr::dict(['x' => 10, 'y' => 20, 'z' => 30]);
        $d_mapped = $dict->map(fn($v) => $v * 3);
        $d_filtered = $dict->filter(fn($v) => $v > 10);
        $d_hasKeyX = $dict->hasKey('x');
        $d_hasKeyW = $dict->hasKey('w');
        $d_hasVal20 = $dict->hasValue(20);
        $d_hasVal99 = $dict->hasValue(99);
        $d_keys = $dict->keys();
        $d_vals = $dict->values();

        // 3. Set
        $set = Arr::set(['apple', 'banana', 'cherry']);
        $s_mapped = $set->map(fn($s) => Str::upperCase($s));
        $s_filtered = $set->filter(fn($s) => $s != 'banana');
        $s_hasKeyApple = $set->hasKey('apple');
        $s_hasKeyOrange = $set->hasKey('orange');
        $s_hasValCherry = $set->hasValue('cherry');
        $s_hasValGrape = $set->hasValue('grape');
        $s_keys = $set->keys();
        $s_vals = $set->values();

        // 4. HashMap
        $map = Arr::hashMap(['name' => 'RHP', 'version' => '2']);
        $m_mapped = $map->map(fn($v) => $v + '_ok');
        $m_filtered = $map->filter(fn($v) => $v == '2');
        $m_hasKeyName = $map->hasKey('name');
        $m_hasKeyMissing = $map->hasKey('missing');
        $m_hasVal2 = $map->hasValue('2');
        $m_hasVal99 = $map->hasValue('99');
        $m_keys = $map->keys();
        $m_vals = $map->values();

        return [
            $l_mapped, $l_filtered, $l_hasKey0, $l_hasKey5, $l_hasVal20, $l_hasVal99, $l_keys, $l_vals,
            $d_mapped, $d_filtered, $d_hasKeyX, $d_hasKeyW, $d_hasVal20, $d_hasVal99, $d_keys, $d_vals,
            $s_mapped, $s_filtered, $s_hasKeyApple, $s_hasKeyOrange, $s_hasValCherry, $s_hasValGrape, $s_keys, $s_vals,
            $m_mapped, $m_filtered, $m_hasKeyName, $m_hasKeyMissing, $m_hasVal2, $m_hasVal99, $m_keys, $m_vals,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();

        // List assertions
        assert_eq!(b[0], PhpValue::list(vec![PhpValue::Int(20), PhpValue::Int(40), PhpValue::Int(60)]));
        assert_eq!(b[1], PhpValue::list(vec![PhpValue::Int(20), PhpValue::Int(30)]));
        assert_eq!(b[2], PhpValue::Bool(true));
        assert_eq!(b[3], PhpValue::Bool(false));
        assert_eq!(b[4], PhpValue::Bool(true));
        assert_eq!(b[5], PhpValue::Bool(false));
        assert_eq!(b[6], PhpValue::list(vec![PhpValue::Int(0), PhpValue::Int(1), PhpValue::Int(2)]));
        assert_eq!(b[7], PhpValue::list(vec![PhpValue::Int(10), PhpValue::Int(20), PhpValue::Int(30)]));

        // Dict assertions
        assert_eq!(b[10], PhpValue::Bool(true));
        assert_eq!(b[11], PhpValue::Bool(false));
        assert_eq!(b[12], PhpValue::Bool(true));
        assert_eq!(b[13], PhpValue::Bool(false));
        assert_eq!(b[14], PhpValue::list(vec![PhpValue::string("x"), PhpValue::string("y"), PhpValue::string("z")]));
        assert_eq!(b[15], PhpValue::list(vec![PhpValue::Int(10), PhpValue::Int(20), PhpValue::Int(30)]));

        // Set assertions
        assert_eq!(b[18], PhpValue::Bool(true));
        assert_eq!(b[19], PhpValue::Bool(false));
        assert_eq!(b[20], PhpValue::Bool(true));
        assert_eq!(b[21], PhpValue::Bool(false));
        if let PhpValue::List(keys_rc) = &b[22] {
            assert_eq!(keys_rc.borrow().len(), 3);
        } else {
            panic!("expected set keys to be a list");
        }

        // HashMap assertions
        assert_eq!(b[26], PhpValue::Bool(true));
        assert_eq!(b[27], PhpValue::Bool(false));
        assert_eq!(b[28], PhpValue::Bool(true));
        assert_eq!(b[29], PhpValue::Bool(false));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_str_check_and_helpers_static_and_unstatic() {
    clear_runtime_closure_macros();

    let code = r#"
        $s1 = "  Hello World  ";
        $c_str = Str::check($s1);
        $c_arr = Str::check([1, 2]);
        $c_int = Str::check(100);
        $c_null = Str::check(null);
        $u_check = $s1->check();

        // Str trim, ltrim, rtrim static
        $t_trim = Str::trim($s1);
        $t_ltrim = Str::ltrim($s1);
        $t_rtrim = Str::rtrim($s1);

        // Str lower, upper static
        $t_lower = Str::lowerCase("RHP LANGUAGE");
        $t_upper = Str::upperCase("rhp language");

        // Str replace static (both argument conventions)
        $t_rep1 = Str::replace("World", "Universe", $s1);
        $t_rep2 = Str::replace($s1, "World", "Universe");

        // Unstatic on string instance
        $u_trim = $s1->trim();
        $u_ltrim = $s1->ltrim();
        $u_rtrim = $s1->rtrim();
        $u_lower = string("RHP")->lowerCase();
        $u_upper = string("rhp")->upperCase();
        $u_replace = $s1->trim()->replace("World", "Galaxy");

        return [
            $c_str, $c_arr, $c_int, $c_null, $u_check,
            $t_trim, $t_ltrim, $t_rtrim,
            $t_lower, $t_upper,
            $t_rep1, $t_rep2,
            $u_trim, $u_ltrim, $u_rtrim,
            $u_lower, $u_upper, $u_replace,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(false));
        assert_eq!(b[2], PhpValue::Bool(false));
        assert_eq!(b[3], PhpValue::Bool(false));
        assert_eq!(b[4], PhpValue::Bool(true));

        assert_eq!(b[5].to_php_string(), "Hello World");
        assert_eq!(b[6].to_php_string(), "Hello World  ");
        assert_eq!(b[7].to_php_string(), "  Hello World");

        assert_eq!(b[8].to_php_string(), "rhp language");
        assert_eq!(b[9].to_php_string(), "RHP LANGUAGE");

        assert_eq!(b[10].to_php_string(), "  Hello Universe  ");
        assert_eq!(b[11].to_php_string(), "  Hello Universe  ");

        assert_eq!(b[12].to_php_string(), "Hello World");
        assert_eq!(b[13].to_php_string(), "Hello World  ");
        assert_eq!(b[14].to_php_string(), "  Hello World");

        assert_eq!(b[15].to_php_string(), "rhp");
        assert_eq!(b[16].to_php_string(), "RHP");
        assert_eq!(b[17].to_php_string(), "Hello Galaxy");
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_arr_check_subtypes() {
    clear_runtime_closure_macros();

    let code = r#"
        $l = Arr::list([1, 2, 3]);
        $d = Arr::dict(['a' => 1]);
        $s = Arr::set(['x', 'y']);
        $m = Arr::hashMap(['k' => 'v']);
        $a = [10, 20];

        // Static Arr::check with subtype arguments
        $l_is_list = Arr::check($l, 'list');
        $l_is_dict = Arr::check($l, 'dict');

        $d_is_dict = Arr::check($d, 'dict');
        $d_is_set = Arr::check($d, 'set');

        $s_is_set = Arr::check($s, 'set');
        $s_is_map = Arr::check($s, 'hashMap');

        $m_is_map = Arr::check($m, 'hashMap');
        $m_is_list = Arr::check($m, 'list');

        $a_is_array = Arr::check($a, 'array');
        $a_is_list = Arr::check($a, 'list');

        // Unstatic check with subtype
        $u_l_list = $l->check('list');
        $u_l_dict = $l->check('dict');
        $u_d_dict = $d->check('dict');
        $u_d_map = $d->check('map');
        $u_s_set = $s->check('set');
        $u_s_dict = $s->check('dict');
        $u_m_map = $m->check('hashMap');
        $u_m_set = $m->check('set');

        return [
            $l_is_list, $l_is_dict,
            $d_is_dict, $d_is_set,
            $s_is_set, $s_is_map,
            $m_is_map, $m_is_list,
            $a_is_array, $a_is_list,
            $u_l_list, $u_l_dict,
            $u_d_dict, $u_d_map,
            $u_s_set, $u_s_dict,
            $u_m_map, $u_m_set,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(false));
        assert_eq!(b[2], PhpValue::Bool(true));
        assert_eq!(b[3], PhpValue::Bool(false));
        assert_eq!(b[4], PhpValue::Bool(true));
        assert_eq!(b[5], PhpValue::Bool(false));
        assert_eq!(b[6], PhpValue::Bool(true));
        assert_eq!(b[7], PhpValue::Bool(false));
        assert_eq!(b[8], PhpValue::Bool(true));
        assert_eq!(b[9], PhpValue::Bool(true));

        assert_eq!(b[10], PhpValue::Bool(true));
        assert_eq!(b[11], PhpValue::Bool(false));
        assert_eq!(b[12], PhpValue::Bool(true));
        assert_eq!(b[13], PhpValue::Bool(false));
        assert_eq!(b[14], PhpValue::Bool(true));
        assert_eq!(b[15], PhpValue::Bool(false));
        assert_eq!(b[16], PhpValue::Bool(true));
        assert_eq!(b[17], PhpValue::Bool(false));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_str_check_encodings() {
    clear_runtime_closure_macros();

    let code = r#"
        $utf8_str = "Hello, 世界!";
        // Shift-JIS encoded bytes for Japanese "こんにちは" (Kon'nichiwa)
        $sjis_str = Str::fromBytes([0x82, 0xB1, 0x82, 0xF1, 0x82, 0xC9, 0x82, 0xBF, 0x82, 0xCD]);

        // Static Str::check with encodings
        $u8_as_u8 = Str::check($utf8_str, 'utf-8');
        $u8_as_ascii = Str::check($utf8_str, 'ascii'); // contains multi-byte unicode chars, so false

        $sjis_as_jshift = Str::check($sjis_str, 'jshift');
        $sjis_as_sjis = Str::check($sjis_str, 'shift_jis');
        $sjis_as_u8 = Str::check($sjis_str, 'utf-8');

        // Unstatic string calls
        $u_u8_as_u8 = $utf8_str->check('utf-8');
        $u_sjis_as_jshift = Str::check($sjis_str, 'jshift');
        $u_sjis_as_u8 = Str::check($sjis_str, 'utf-8');

        return [
            $u8_as_u8, $u8_as_ascii,
            $sjis_as_jshift, $sjis_as_sjis, $sjis_as_u8,
            $u_u8_as_u8, $u_sjis_as_jshift, $u_sjis_as_u8,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(false));
        assert_eq!(b[2], PhpValue::Bool(true));
        assert_eq!(b[3], PhpValue::Bool(true));
        assert_eq!(b[4], PhpValue::Bool(false));
        assert_eq!(b[5], PhpValue::Bool(true));
        assert_eq!(b[6], PhpValue::Bool(true));
        assert_eq!(b[7], PhpValue::Bool(false));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_string_non_static_helpers_and_regex_class() {
    clear_runtime_closure_macros();

    let code = r#"
        $text = "The quick brown fox jumps over the lazy dog";

        // 1. ->contains(substring)
        $inc_fox = $text->contains("fox");
        $inc_cat = $text->contains("cat");

        // 2. ->startsWith(substring)
        $sw_the = $text->startsWith("The");
        $sw_quick = $text->startsWith("quick");

        // 3. ->endsWith(substring)
        $ew_dog = $text->endsWith("dog");
        $ew_cat = $text->endsWith("cat");

        // 4. ->indexOf(substring)
        $idx_quick = $text->indexOf("quick"); // pos 4
        $idx_fox = $text->indexOf("fox");     // pos 16
        $idx_none = $text->indexOf("unicorn"); // null

        // Multi-byte character find test
        $utf8_text = "Hello 🌍 World!";
        $idx_world = $utf8_text->indexOf("World"); // char position 8

        // Static Str::indexOf
        $s_find_fox = Str::indexOf($text, "fox"); // pos 16
        $s_find_none = Str::indexOf($text, "unicorn"); // null

        // Helper function strpos
        $sp_quick = strpos($text, "quick"); // pos 4
        $sp_none = strpos($text, "unicorn"); // false
        $sp_offset = strpos($text, "the", 20); // pos 31

        // 5. ->testRegex(regex)
        $rx_match1 = $text->testRegex("/^The quick/i");
        $rx_match2 = $text->testRegex("/^fox/");
        $rx_match3 = $text->testRegex('/\\blazy\\b/');
        $rx_match4 = string("user@example.com")->testRegex('/^[\\w\\.\\-]+@[\\w\\-]+\\.[a-zA-Z]{2,}$/');
        $rx_match5 = string("invalid-email")->testRegex('/^[\\w\\.\\-]+@[\\w\\-]+\\.[a-zA-Z]{2,}$/');

        // 6. Regex::isValid($pattern)
        $v1 = Regex::isValid('/^[0-9]+$/');
        $v2 = Regex::isValid("/[a-z]+/i");
        $v3 = Regex::isValid("[unclosed-group");

        // 7. Regex::testString($pattern, $subject)
        $t1 = Regex::testString('/^\\d{4}-\\d{2}-\\d{2}$/', "2026-10-25");
        $t2 = Regex::testString('/^\\d{4}-\\d{2}-\\d{2}$/', "invalid-date");
        $t3 = Regex::testString("/rhp/i", "RHP high-performance runtime");

        return [
            $inc_fox, $inc_cat,
            $sw_the, $sw_quick,
            $ew_dog, $ew_cat,
            $idx_quick, $idx_fox, $idx_none, $idx_world,
            $s_find_fox, $s_find_none,
            $sp_quick, $sp_none, $sp_offset,
            $rx_match1, $rx_match2, $rx_match3, $rx_match4, $rx_match5,
            $v1, $v2, $v3,
            $t1, $t2, $t3,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        // includes
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(false));

        // startsWith
        assert_eq!(b[2], PhpValue::Bool(true));
        assert_eq!(b[3], PhpValue::Bool(false));

        // endsWith
        assert_eq!(b[4], PhpValue::Bool(true));
        assert_eq!(b[5], PhpValue::Bool(false));

        // find (returns null if not found)
        assert_eq!(b[6], PhpValue::Int(4));
        assert_eq!(b[7], PhpValue::Int(16));
        assert_eq!(b[8], PhpValue::Null);
        assert_eq!(b[9], PhpValue::Int(8));

        // Str::find static
        assert_eq!(b[10], PhpValue::Int(16));
        assert_eq!(b[11], PhpValue::Null);

        // Helper function strpos
        assert_eq!(b[12], PhpValue::Int(4));
        assert_eq!(b[13], PhpValue::Bool(false));
        assert_eq!(b[14], PhpValue::Int(31));

        // testRegex
        assert_eq!(b[15], PhpValue::Bool(true));
        assert_eq!(b[16], PhpValue::Bool(false));
        assert_eq!(b[17], PhpValue::Bool(true));
        assert_eq!(b[18], PhpValue::Bool(true));
        assert_eq!(b[19], PhpValue::Bool(false));

        // Regex::isValid
        assert_eq!(b[20], PhpValue::Bool(true));
        assert_eq!(b[21], PhpValue::Bool(true));
        assert_eq!(b[22], PhpValue::Bool(false));

        // Regex::testString
        assert_eq!(b[23], PhpValue::Bool(true));
        assert_eq!(b[24], PhpValue::Bool(false));
        assert_eq!(b[25], PhpValue::Bool(true));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_float_round_floor_ceil_ciel_helpers() {
    clear_runtime_closure_macros();

    let code = r#"
        $pi = 3.14159;
        $num1 = 3.6;
        $num2 = 3.2;
        $neg = -3.2;

        // 1. Fluent unstatic calls on float
        $r1 = $pi->round(2);
        $r2 = $num1->round();
        $f1 = $num1->floor();
        $f2 = $neg->floor();
        $c1 = $num2->ceil();
        $c2 = $num2->ciel(); // user-specified alias

        // 2. Static Float facade calls
        $sf_round = Float::round($pi, 2);
        $sf_floor = Float::floor(3.9);
        $sf_ceil = Float::ceil(3.1);
        $sf_ciel = Float::ciel(3.1);

        // 3. Global function calls
        $g_round = round($pi, 2);
        $g_floor = floor(3.9);
        $g_ceil = ceil(3.1);
        $g_ciel = ciel(3.1);

        // 4. The same helpers on a float() constructor
        $w_round = $pi->round(2);
        $w_floor = float(3.9)->floor();
        $w_ceil = float(3.1)->ceil();
        $w_ciel = float(3.1)->ciel();

        return [
            $r1, $r2, $f1, $f2, $c1, $c2,
            $sf_round, $sf_floor, $sf_ceil, $sf_ciel,
            $g_round, $g_floor, $g_ceil, $g_ciel,
            $w_round, $w_floor, $w_ceil, $w_ciel,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert!((b[0].to_f32().unwrap() - 3.14).abs() < 1e-4);
        assert!((b[1].to_f32().unwrap() - 4.0).abs() < 1e-4);
        assert!((b[2].to_f32().unwrap() - 3.0).abs() < 1e-4);
        assert!((b[3].to_f32().unwrap() - (-4.0)).abs() < 1e-4);
        assert!((b[4].to_f32().unwrap() - 4.0).abs() < 1e-4);
        assert!((b[5].to_f32().unwrap() - 4.0).abs() < 1e-4);

        assert!((b[6].to_f32().unwrap() - 3.14).abs() < 1e-4);
        assert!((b[7].to_f32().unwrap() - 3.0).abs() < 1e-4);
        assert!((b[8].to_f32().unwrap() - 4.0).abs() < 1e-4);
        assert!((b[9].to_f32().unwrap() - 4.0).abs() < 1e-4);

        assert!((b[10].to_f32().unwrap() - 3.14).abs() < 1e-4);
        assert!((b[11].to_f32().unwrap() - 3.0).abs() < 1e-4);
        assert!((b[12].to_f32().unwrap() - 4.0).abs() < 1e-4);
        assert!((b[13].to_f32().unwrap() - 4.0).abs() < 1e-4);

        assert!((b[14].to_f32().unwrap() - 3.14).abs() < 1e-4);
        assert!((b[15].to_f32().unwrap() - 3.0).abs() < 1e-4);
        assert!((b[16].to_f32().unwrap() - 4.0).abs() < 1e-4);
        assert!((b[17].to_f32().unwrap() - 4.0).abs() < 1e-4);
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_str_digit_alpha_alnum_helpers() {
    clear_runtime_closure_macros();

    let code = r#"
        // 1. Static Str::digit
        $d1 = Str::digit("123456");
        $d2 = Str::digit("123a45");
        $d3 = Str::digit("");
        $d4 = Str::digit("   ");
        $d5 = Str::digit(42);
        $d6 = Str::digit(-42);
        $d7 = Str::digit(null);
        $d8 = Str::digit([1, 2]);

        // 2. Static Str::alpha
        $a1 = Str::alpha("HelloWorld");
        $a2 = Str::alpha("Hello World");
        $a3 = Str::alpha("Hello123");
        $a4 = Str::alpha("");
        $a5 = Str::alpha(null);
        $a6 = Str::alpha([1, 2]);

        // 3. Static Str::alnum
        $an1 = Str::alnum("HelloWorld");
        $an2 = Str::alnum("123456");
        $an3 = Str::alnum("Hello123");
        $an4 = Str::alnum("Hello 123");
        $an5 = Str::alnum("Hello-123");
        $an6 = Str::alnum("");
        $an7 = Str::alnum(null);
        $an8 = Str::alnum([1, 2]);

        // 4. Instance fluent methods
        $u_d1 = string("98765")->digit();
        $u_d2 = string("987a")->digit();
        $u_a1 = string("QuickBrownFox")->alpha();
        $u_a2 = string("Quick 123")->alpha();
        $u_an1 = string("AlphaNum99")->alnum();
        $u_an2 = string("Not_Alnum!")->alnum();

        // 5. Aliases
        $alias_d = Str::isDigit("123");
        $alias_a = Str::isAlpha("abc");
        $alias_an = Str::isAlnum("abc123");
        $u_alias_d = string("123")->isDigit();
        $u_alias_a = string("abc")->isAlpha();
        $u_alias_an = string("abc123")->isAlnum();

        // 6. Legacy PHP function mappings
        $legacy_d = ctype_digit("999");
        $legacy_a = ctype_alpha("Word");
        $legacy_an = ctype_alnum("Word999");

        return [
            $d1, $d2, $d3, $d4, $d5, $d6, $d7, $d8,
            $a1, $a2, $a3, $a4, $a5, $a6,
            $an1, $an2, $an3, $an4, $an5, $an6, $an7, $an8,
            $u_d1, $u_d2, $u_a1, $u_a2, $u_an1, $u_an2,
            $alias_d, $alias_a, $alias_an, $u_alias_d, $u_alias_a, $u_alias_an,
            $legacy_d, $legacy_a, $legacy_an,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        // 1. digit
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(false));
        assert_eq!(b[2], PhpValue::Bool(false));
        assert_eq!(b[3], PhpValue::Bool(false));
        assert_eq!(b[4], PhpValue::Bool(true));
        assert_eq!(b[5], PhpValue::Bool(false));
        assert_eq!(b[6], PhpValue::Bool(false));
        assert_eq!(b[7], PhpValue::Bool(false));

        // 2. alpha
        assert_eq!(b[8], PhpValue::Bool(true));
        assert_eq!(b[9], PhpValue::Bool(false));
        assert_eq!(b[10], PhpValue::Bool(false));
        assert_eq!(b[11], PhpValue::Bool(false));
        assert_eq!(b[12], PhpValue::Bool(false));
        assert_eq!(b[13], PhpValue::Bool(false));

        // 3. alnum
        assert_eq!(b[14], PhpValue::Bool(true));
        assert_eq!(b[15], PhpValue::Bool(true));
        assert_eq!(b[16], PhpValue::Bool(true));
        assert_eq!(b[17], PhpValue::Bool(false));
        assert_eq!(b[18], PhpValue::Bool(false));
        assert_eq!(b[19], PhpValue::Bool(false));
        assert_eq!(b[20], PhpValue::Bool(false));
        assert_eq!(b[21], PhpValue::Bool(false));

        // 4. instance methods
        assert_eq!(b[22], PhpValue::Bool(true));
        assert_eq!(b[23], PhpValue::Bool(false));
        assert_eq!(b[24], PhpValue::Bool(true));
        assert_eq!(b[25], PhpValue::Bool(false));
        assert_eq!(b[26], PhpValue::Bool(true));
        assert_eq!(b[27], PhpValue::Bool(false));

        // 5. aliases
        assert_eq!(b[28], PhpValue::Bool(true));
        assert_eq!(b[29], PhpValue::Bool(true));
        assert_eq!(b[30], PhpValue::Bool(true));
        assert_eq!(b[31], PhpValue::Bool(true));
        assert_eq!(b[32], PhpValue::Bool(true));
        assert_eq!(b[33], PhpValue::Bool(true));

        // 6. legacy
        assert_eq!(b[34], PhpValue::Bool(true));
        assert_eq!(b[35], PhpValue::Bool(true));
        assert_eq!(b[36], PhpValue::Bool(true));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_str_binary_and_case_comparison_helpers() {
    clear_runtime_closure_macros();

    let code = r#"
        // 1. Static Str::strcmp (binary-safe, case-sensitive)
        $c1 = Str::strcmp("apple", "apple");
        $c2 = Str::strcmp("apple", "banana");
        $c3 = Str::strcmp("banana", "apple");
        $c4 = Str::strcmp("Apple", "apple");
        $c5 = Str::strcmp("apple\0one", "apple\0one");
        $c6 = Str::strcmp("apple\0one", "apple\0two");
        $c7 = Str::strcmp("apple\0two", "apple\0one");

        // 2. Static Str::strcasecmp (binary-safe, case-insensitive)
        $ci1 = Str::strcasecmp("apple", "APPLE");
        $ci2 = Str::strcasecmp("Apple", "banana");
        $ci3 = Str::strcasecmp("BANANA", "apple");
        $ci4 = Str::strcasecmp("apple\0ONE", "APPLE\0one");
        $ci5 = Str::strcasecmp("apple\0ONE", "APPLE\0two");

        // 3. Static Str::strncmp (binary-safe prefix comparison)
        $nc1 = Str::strncmp("hello123", "hello456", 5);
        $nc2 = Str::strncmp("hello123", "hello456", 6);
        $nc3 = Str::strncmp("hello456", "hello123", 6);
        $nc4 = Str::strncmp("hello", "world", 0);
        $nc5 = Str::strncmp("abc\0one", "abc\0two", 4);
        $nc6 = Str::strncmp("abc\0one", "abc\0two", 5);

        // 4. Static Str::strncasecmp (binary-safe, case-insensitive prefix comparison)
        $nci1 = Str::strncasecmp("HELLO123", "hello456", 5);
        $nci2 = Str::strncasecmp("HELLO123", "hello456", 6);
        $nci3 = Str::strncasecmp("ABC\0ONE", "abc\0two", 4);
        $nci4 = Str::strncasecmp("ABC\0ONE", "abc\0two", 5);

        // 5. Fluent instance method calls
        $u_c1 = string("hello")->strcmp("hello");
        $u_c2 = string("hello")->strcmp("HELLO");
        $u_ci1 = string("hello")->strcasecmp("HELLO");
        $u_nc1 = string("prefix_A")->strncmp("prefix_B", 6);
        $u_nci1 = string("PREFIX_A")->strncasecmp("prefix_B", 6);

        // 6. Aliases
        $alias_cmp = Str::cmp("abc", "abc");
        $alias_casecmp = Str::casecmp("abc", "ABC");
        $alias_ncmp = Str::ncmp("abc1", "abc2", 3);
        $alias_ncasecmp = Str::ncasecmp("ABC1", "abc2", 3);

        // 7. Legacy procedural PHP functions
        $legacy_strcmp = strcmp("foo", "foo");
        $legacy_strcasecmp = strcasecmp("foo", "FOO");
        $legacy_strncmp = strncmp("foobar", "foobaz", 5);
        $legacy_strncasecmp = strncasecmp("FOOBAR", "foobaz", 5);

        return [
            $c1, $c2, $c3, $c4, $c5, $c6, $c7,
            $ci1, $ci2, $ci3, $ci4, $ci5,
            $nc1, $nc2, $nc3, $nc4, $nc5, $nc6,
            $nci1, $nci2, $nci3, $nci4,
            $u_c1, $u_c2, $u_ci1, $u_nc1, $u_nci1,
            $alias_cmp, $alias_casecmp, $alias_ncmp, $alias_ncasecmp,
            $legacy_strcmp, $legacy_strcasecmp, $legacy_strncmp, $legacy_strncasecmp,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        // 1. strcmp
        assert_eq!(b[0], PhpValue::Int(0));
        assert_eq!(b[1], PhpValue::Int(-1));
        assert_eq!(b[2], PhpValue::Int(1));
        assert_eq!(b[3], PhpValue::Int(-1));
        assert_eq!(b[4], PhpValue::Int(0));
        assert_eq!(b[5], PhpValue::Int(-1));
        assert_eq!(b[6], PhpValue::Int(1));

        // 2. strcasecmp
        assert_eq!(b[7], PhpValue::Int(0));
        assert_eq!(b[8], PhpValue::Int(-1));
        assert_eq!(b[9], PhpValue::Int(1));
        assert_eq!(b[10], PhpValue::Int(0));
        assert_eq!(b[11], PhpValue::Int(-1));

        // 3. strncmp
        assert_eq!(b[12], PhpValue::Int(0));
        assert_eq!(b[13], PhpValue::Int(-1));
        assert_eq!(b[14], PhpValue::Int(1));
        assert_eq!(b[15], PhpValue::Int(0));
        assert_eq!(b[16], PhpValue::Int(0));
        assert_eq!(b[17], PhpValue::Int(-1));

        // 4. strncasecmp
        assert_eq!(b[18], PhpValue::Int(0));
        assert_eq!(b[19], PhpValue::Int(-1));
        assert_eq!(b[20], PhpValue::Int(0));
        assert_eq!(b[21], PhpValue::Int(-1));

        // 5. fluent calls
        assert_eq!(b[22], PhpValue::Int(0));
        assert_eq!(b[23], PhpValue::Int(1));
        assert_eq!(b[24], PhpValue::Int(0));
        assert_eq!(b[25], PhpValue::Int(0));
        assert_eq!(b[26], PhpValue::Int(0));

        // 6. aliases
        assert_eq!(b[27], PhpValue::Int(0));
        assert_eq!(b[28], PhpValue::Int(0));
        assert_eq!(b[29], PhpValue::Int(0));
        assert_eq!(b[30], PhpValue::Int(0));

        // 7. legacy
        assert_eq!(b[31], PhpValue::Int(0));
        assert_eq!(b[32], PhpValue::Int(0));
        assert_eq!(b[33], PhpValue::Int(0));
        assert_eq!(b[34], PhpValue::Int(0));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_strncmp_negative_length_rejected() {
    clear_runtime_closure_macros();

    let res = run_source("Str::strncmp('a', 'b', -1);");
    assert!(res.is_err(), "strncmp with negative length must return error");

    let res2 = run_source("strncmp('a', 'b', -5);");
    assert!(res2.is_err(), "legacy strncmp with negative length must return error");

    let res3 = run_source("Str::strncasecmp('a', 'b', -1);");
    assert!(res3.is_err(), "strncasecmp with negative length must return error");

    let res4 = run_source("strncasecmp('a', 'b', -5);");
    assert!(res4.is_err(), "legacy strncasecmp with negative length must return error");
}

#[test]
fn test_arr_from_type_inspection_and_scalar_wrapping() {
    clear_runtime_closure_macros();

    let code = r#"
        // 1. Array type inspection
        $empty = Arr::from([]);
        $list = Arr::from([1, 2, 3]);
        $dict = Arr::from(['a' => 10, 'b' => 20]);
        $set = Arr::from(Arr::set(['alpha', 'beta']));
        $map = Arr::from(Arr::hashMap(['k1' => 'v1']));

        // Check types via Arr::check
        $is_empty_list = Arr::check($empty, 'list');
        $is_list = Arr::check($list, 'list');
        $is_dict = Arr::check($dict, 'dict');
        $is_set = Arr::check($set, 'set');
        $is_map = Arr::check($map, 'hashMap');

        // 2. Scalars wrapping
        $from_str = Arr::from('str');
        $from_int = Arr::from(123);
        $from_float = Arr::from(45.67);

        return [
            $is_empty_list, $is_list, $is_dict, $is_set, $is_map,
            $from_str, $from_int, $from_float
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert_eq!(b[0], PhpValue::Bool(true));
        assert_eq!(b[1], PhpValue::Bool(true));
        assert_eq!(b[2], PhpValue::Bool(true));
        assert_eq!(b[3], PhpValue::Bool(true));
        assert_eq!(b[4], PhpValue::Bool(true));

        assert_eq!(b[5], PhpValue::list(vec![PhpValue::string("str")]));
        assert_eq!(b[6], PhpValue::list(vec![PhpValue::Int(123)]));
        assert_eq!(b[7], PhpValue::list(vec![PhpValue::Float(45.67)]));
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_str_casing_helpers_lowercase_uppercase_camelcase_pascalcase_snakecase() {
    clear_runtime_closure_macros();

    let code = r#"
        $text = "hello_world_php";

        // 1. Static Str facade calls
        $s_lower = Str::lowerCase("HELLO WORLD");
        $s_upper = Str::upperCase("hello world");
        $s_camel = Str::camelCase($text);
        $s_pascal = Str::pascalCase($text);
        $s_snake = Str::snakeCase("helloWorldPhp");

        // 2. Fluent instance method calls
        $u_lower = string("HELLO WORLD")->lowerCase();
        $u_upper = string("hello world")->upperCase();
        $u_camel = $text->camelCase();
        $u_pascal = $text->pascalCase();
        $u_snake = string("HelloWorldPhp")->snakeCase();

        // 3. Standalone global function calls
        $g_lower = lowerCase("HELLO WORLD");
        $g_upper = upperCase("hello world");
        $g_camel = camelCase($text);
        $g_pascal = pascalCase($text);
        $g_snake = snakeCase("HelloWorldPhp");

        // 4. Legacy compatibility
        $leg_lower = strtolower("HELLO WORLD");
        $leg_upper = strtoupper("hello world");

        return [
            $s_lower, $s_upper, $s_camel, $s_pascal, $s_snake,
            $u_lower, $u_upper, $u_camel, $u_pascal, $u_snake,
            $g_lower, $g_upper, $g_camel, $g_pascal, $g_snake,
            $leg_lower, $leg_upper,
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        // 1. Static
        assert_eq!(b[0].to_php_string(), "hello world");
        assert_eq!(b[1].to_php_string(), "HELLO WORLD");
        assert_eq!(b[2].to_php_string(), "helloWorldPhp");
        assert_eq!(b[3].to_php_string(), "HelloWorldPhp");
        assert_eq!(b[4].to_php_string(), "hello_world_php");

        // 2. Fluent instance
        assert_eq!(b[5].to_php_string(), "hello world");
        assert_eq!(b[6].to_php_string(), "HELLO WORLD");
        assert_eq!(b[7].to_php_string(), "helloWorldPhp");
        assert_eq!(b[8].to_php_string(), "HelloWorldPhp");
        assert_eq!(b[9].to_php_string(), "hello_world_php");

        // 3. Standalone
        assert_eq!(b[10].to_php_string(), "hello world");
        assert_eq!(b[11].to_php_string(), "HELLO WORLD");
        assert_eq!(b[12].to_php_string(), "helloWorldPhp");
        assert_eq!(b[13].to_php_string(), "HelloWorldPhp");
        assert_eq!(b[14].to_php_string(), "hello_world_php");

        // 4. Legacy
        assert_eq!(b[15].to_php_string(), "hello world");
        assert_eq!(b[16].to_php_string(), "HELLO WORLD");
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_from_syntax_arrow_operator_chaining() {
    clear_runtime_closure_macros();

    let code = r#"
        // Arr::from returning native types, allowing arrow operator methods
        $joined_list = Arr::from([1, 2, 3])->join();
        $joined_custom = Arr::from(['x', 'y', 'z'])->join('-');
        $joined_dict = Arr::from(['a' => 10, 'b' => 20])->join(',');

        // Str::from returning native string, allowing arrow operator methods
        $str = Str::from('str');
        $str_split = $str->split();
        $str_direct_split = Str::from('str')->split();
        $str_split_delim = Str::from('a,b,c')->split(',');
        $str_from_int = Str::from(123);
        $str_from_float = Str::from(45.67);
        $cast_split = string(123)->split();

        return [
            $joined_list,
            $joined_custom,
            $joined_dict,
            $str_split,
            $str_direct_split,
            $str_split_delim,
            $str_from_int,
            $str_from_float,
            $cast_split
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        assert_eq!(b[0], PhpValue::string("1,2,3"));
        assert_eq!(b[1], PhpValue::string("x-y-z"));
        assert_eq!(b[2], PhpValue::string("10,20"));

        let chars = PhpValue::list(vec![
            PhpValue::string("s"),
            PhpValue::string("t"),
            PhpValue::string("r"),
        ]);
        assert_eq!(b[3], chars);
        assert_eq!(b[4], chars);

        let parts = PhpValue::list(vec![
            PhpValue::string("a"),
            PhpValue::string("b"),
            PhpValue::string("c"),
        ]);
        assert_eq!(b[5], parts);
        assert_eq!(b[6], PhpValue::string("123"));
        assert_eq!(b[7], PhpValue::string("45.67"));
        let digits = PhpValue::list(vec![
            PhpValue::string("1"),
            PhpValue::string("2"),
            PhpValue::string("3"),
        ]);
        assert_eq!(b[8], digits);
    } else {
        panic!("expected array/list result");
    }
}

#[test]
fn test_explode_and_implode_sugar_syntax() {
    clear_runtime_closure_macros();

    let code = r#"
        $str = "hello,world,rhp";
        $arr = ["apple", "banana", "cherry"];

        // explode is sugar syntax for list $arr = $str->split()
        $parts_arrow = $str->split(',');
        $parts_explode_method = $str->explode(',');
        $parts_explode_fn = explode(',', $str);

        // implode is sugar syntax for string $str = $arr->join()
        $joined_arrow = $arr->join(',');
        $joined_implode_method = $arr->implode(',');
        $joined_implode_fn = implode(',', $arr);

        return [
            $parts_arrow,
            $parts_explode_method,
            $parts_explode_fn,
            $joined_arrow,
            $joined_implode_method,
            $joined_implode_fn
        ];
    "#;

    let res = run_source(code).expect("evaluation failed");
    if let PhpValue::Array(arr) | PhpValue::List(arr) = res {
        let b = arr.borrow();
        let expected_parts = PhpValue::list(vec![
            PhpValue::string("hello"),
            PhpValue::string("world"),
            PhpValue::string("rhp"),
        ]);
        assert_eq!(b[0], expected_parts);
        assert_eq!(b[1], expected_parts);
        assert_eq!(b[2], expected_parts);

        let expected_joined = PhpValue::string("apple,banana,cherry");
        assert_eq!(b[3], expected_joined);
        assert_eq!(b[4], expected_joined);
        assert_eq!(b[5], expected_joined);
    } else {
        panic!("expected array/list result");
    }
}



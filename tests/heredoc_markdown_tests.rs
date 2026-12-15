use rhp::lexer::{Lexer, Token};
use rhp::lint::format_source;
use rhp::{run_source, PhpValue};

#[test]
fn quotes_interpolate_without_space_and_backticks_are_raw() {
    let source = r#"
        $name = "Ada";
        $price = "Total: $100";
        $css = "body { $color: red; }";
        $interp = "Hello {$name}";
        $single = 'Hello {$name}';
        $spaced = "Hello { $name }";
        $escaped = "Hello \{$name}";
        $path = `C:\new\test`;
        $re = `\d+\.\d+`;
        return [$price, $css, $interp, $single, $spaced, $escaped, $path, $re];
    "#;
    let value = run_source(source).expect("run");
    let list = match &value {
        PhpValue::List(items) | PhpValue::Array(items) => items.borrow().clone(),
        other => panic!("expected list, got {other:?}"),
    };
    let text = |v: &PhpValue| v.to_php_string();
    assert_eq!(text(&list[0]), "Total: $100");
    assert_eq!(text(&list[1]), "body { $color: red; }");
    assert_eq!(text(&list[2]), "Hello Ada");
    assert_eq!(text(&list[3]), "Hello {$name}");
    assert_eq!(text(&list[4]), "Hello { $name }");
    assert_eq!(text(&list[5]), "Hello {$name}");
    assert_eq!(text(&list[6]), r"C:\new\test");
    assert_eq!(text(&list[7]), r"\d+\.\d+");
}

#[test]
fn triple_quote_interpolates_and_strips_closing_indent() {
    let source = r#"
        $name = "Ada";
        $html = """
            <div>{$name}</div>
            <p>{ $name }</p>
            """;
        return $html;
    "#;
    let html = run_source(source).expect("run");
    assert_eq!(html.to_php_string(), "<div>Ada</div>\n<p>{ $name }</p>");
}

#[test]
fn multiline_backtick_is_raw_and_strips_closing_indent() {
    let source = r#"
        $name = "Ada";
        $block = ```
            \n{$name}
            ```;
        return $block;
    "#;
    let block = run_source(source).expect("run");
    assert_eq!(block.to_php_string(), r"\n{$name}");
}

#[test]
fn two_backtick_fence_can_hold_one_backtick() {
    let tokens = Lexer::tokenize("``SELECT `id` FROM t``").expect("fence");
    assert_eq!(tokens[0].token.raw_string_content(), Some("SELECT `id` FROM t"));
    assert!(!tokens[0].token.has_interpolation());
}

#[test]
fn newline_inside_double_quote_is_unterminated() {
    assert!(Lexer::tokenize("\"hello\nworld\"").is_err());
}

#[test]
fn only_double_quotes_report_interpolation() {
    let double = Lexer::tokenize(r#""Hello {$name}""#).unwrap();
    let single = Lexer::tokenize(r#"'Hello {$name}'"#).unwrap();
    assert!(double[0].token.has_interpolation());
    assert!(!single[0].token.has_interpolation());
    let bare = Lexer::tokenize(r#""Hello $name""#).unwrap();
    assert!(!bare[0].token.has_interpolation());
}

#[test]
fn bytes_prefix_does_not_interpolate_and_plain_string_is_not_bytes() {
    let raw = Lexer::tokenize(r#"b"{$x}""#).unwrap();
    assert!(!raw[0].token.has_interpolation());
    assert_eq!(raw[0].token.unescape_bytes().unwrap(), b"{$x}".to_vec());

    let backtick_bytes = Lexer::tokenize(r"b`\n`").unwrap();
    assert_eq!(backtick_bytes[0].token, Token::BacktickBytes(r"b`\n`"));
    assert_eq!(backtick_bytes[0].token.unescape_bytes().unwrap(), br"\n".to_vec());

    let bad = run_source("$b: bytes = \"hi\"; return $b;");
    assert!(bad.is_err(), "plain string must not become bytes");

    let interp = run_source("$b: bytes = b\"hi\"; return \"x{$b}\";");
    assert!(interp.is_err(), "bytes must not interpolate into a string");
}

#[test]
fn formatter_does_not_rewrite_multiline_string_bodies() {
    let src = concat!(
        "$html = \"\"\"\n",
        "<div>{$name}</div>\n",
        "\"\"\";\n"
    );
    let formatted = format_source(src);
    assert!(formatted.contains("<div>{$name}</div>\n"));
    assert!(!formatted.contains("\t<div>"));
}

#[test]
fn upgrade_php_heredoc_and_nowdoc() {
    let php = concat!(
        "$str = <<<HTML\n",
        "<div>Hello</div>\n",
        "HTML;\n",
        "$sql = <<<'SQL'\n",
        "SELECT * FROM users\n",
        "SQL;\n",
        "$eof = <<<EOF\n",
        "Simple string\n",
        "EOF;\n"
    );
    let (upgraded, count) = rhp::lint::upgrade_php::upgrade_heredoc_blocks(php);
    assert_eq!(count, 3);
    assert!(upgraded.contains("\"\"\"\n<div>Hello</div>\n\"\"\";"));
    assert!(upgraded.contains("`\nSELECT * FROM users\n`;"));
    assert!(upgraded.contains("\"\"\"\nSimple string\n\"\"\";"));
}

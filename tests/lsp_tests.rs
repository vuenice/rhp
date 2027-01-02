//! Drives `rhp lsp` over its stdin and stdout, as an editor does.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

const URI: &str = "file:///tmp/main.rhp";
const TIMEOUT: Duration = Duration::from_secs(60);

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    last_id: i64,
}

impl Client {
    /// Start the server without initializing it.
    fn spawn(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rhp"))
            .arg("lsp")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("Failed to start rhp lsp");
        let stdin = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
        let (sender, messages) = channel();
        // Read on a thread, so that a missing answer fails the test instead of blocking it.
        std::thread::spawn(move || {
            while let Some(message) = read_message(&mut stdout) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            messages,
            last_id: 0,
        }
    }

    fn start() -> Self {
        let mut client = Self::spawn(&[]);
        let result = client.request(
            "initialize",
            json!({ "processId": null, "rootUri": null, "capabilities": {} }),
        );
        assert!(
            result["result"]["capabilities"].is_object(),
            "unexpected answer: {}",
            result
        );
        client.notify("initialized", json!({}));
        client
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(bytes).expect("Failed to write to rhp lsp");
        stdin.flush().expect("Failed to flush");
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        self.send_raw(format!("Content-Length: {}\r\n\r\n{}", body.len(), body).as_bytes());
    }

    fn receive(&self) -> Value {
        self.messages
            .recv_timeout(TIMEOUT)
            .expect("rhp lsp did not answer")
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Send a request and return the next message, which must be its answer.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let answer = self.receive();
        assert_eq!(answer["id"], id, "unexpected message: {}", answer);
        answer
    }

    fn error_code(&mut self, method: &str, params: Value) -> Value {
        self.request(method, params)["error"]["code"].clone()
    }

    fn receive_diagnostics(&self) -> Value {
        let message = self.receive();
        assert_eq!(
            message["method"], "textDocument/publishDiagnostics",
            "unexpected message: {}",
            message
        );
        message["params"].clone()
    }

    fn open(&mut self, uri: &str, text: &str) -> Vec<Value> {
        let document = json!({ "uri": uri, "languageId": "rhp", "version": 1, "text": text });
        self.notify("textDocument/didOpen", json!({ "textDocument": document }));
        let params = self.receive_diagnostics();
        assert_eq!(params["uri"], uri);
        params["diagnostics"]
            .as_array()
            .expect("diagnostics is an array")
            .clone()
    }

    fn change(&mut self, version: i64, text: &str) -> Value {
        self.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": URI, "version": version }, "contentChanges": [{ "text": text }] }),
        );
        self.receive_diagnostics()
    }

    fn formatting(&mut self, uri: &str) -> Value {
        let params = json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": true } });
        self.request("textDocument/formatting", params)["result"].clone()
    }

    fn symbols(&mut self, uri: &str) -> Value {
        self.request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": uri } }),
        )["result"]
            .clone()
    }

    /// Close stdin and return the exit code.
    fn wait(&mut self) -> Option<i32> {
        self.stdin = None;
        self.child
            .wait()
            .expect("Failed to wait for rhp lsp")
            .code()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_message(stdout: &mut impl BufRead) -> Option<Value> {
    let mut header = String::new();
    stdout
        .read_line(&mut header)
        .ok()
        .filter(|&read| read > 0)?;
    let length = header
        .strip_prefix("Content-Length: ")
        .and_then(|length| length.trim_end().parse().ok())
        .unwrap_or_else(|| panic!("stdout carries something else than a message: {:?}", header));
    let mut blank = String::new();
    stdout.read_line(&mut blank).ok()?;
    assert_eq!(blank, "\r\n");
    let mut body = vec![0; length];
    stdout.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice(&body).expect("the body is JSON"))
}

fn range(start: (usize, usize), end: (usize, usize)) -> Value {
    json!({
        "start": { "line": start.0, "character": start.1 },
        "end": { "line": end.0, "character": end.1 },
    })
}

fn codes(diagnostics: &[Value]) -> Vec<&str> {
    diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic["code"].as_str())
        .collect()
}

/// Text that an LSP range selects, counting columns in UTF-16 code units.
fn select(text: &str, range: &Value) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let offset = |position: &Value| {
        let line = position["line"].as_u64().expect("line") as usize;
        let line_start = match line {
            0 => 0,
            _ => {
                units
                    .iter()
                    .enumerate()
                    .filter(|(_, unit)| **unit == 10)
                    .nth(line - 1)
                    .expect("line exists")
                    .0
                    + 1
            }
        };
        line_start + position["character"].as_u64().expect("character") as usize
    };
    String::from_utf16(&units[offset(&range["start"])..offset(&range["end"])])
        .expect("whole characters")
}

#[test]
fn test_lsp_lifecycle_and_exit_code() {
    let mut client = Client::spawn(&["--stdio"]);
    assert_eq!(
        client.error_code("textDocument/formatting", json!({})),
        -32002
    );

    let answer = client.request("initialize", json!({ "capabilities": {} }));
    let capabilities = &answer["result"]["capabilities"];
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    assert_eq!(capabilities["textDocumentSync"]["change"], 1);
    assert_eq!(capabilities["documentFormattingProvider"], true);
    assert_eq!(capabilities["documentSymbolProvider"], true);
    assert_eq!(answer["result"]["serverInfo"]["name"], "rhp");

    client.notify("initialized", json!({}));
    assert_eq!(client.error_code("initialize", json!({})), -32600);

    let answer = client.request("shutdown", Value::Null);
    assert_eq!(answer.get("result"), Some(&Value::Null));
    assert_eq!(
        client.error_code("textDocument/formatting", json!({})),
        -32600
    );

    // The process must end on `exit` itself, while stdin is still open.
    client.notify("exit", Value::Null);
    assert_eq!(client.child.wait().expect("Failed to wait").code(), Some(0));
}

#[test]
fn test_lsp_exit_without_shutdown_is_a_failure_and_end_of_input_is_not() {
    let mut client = Client::start();
    client.notify("exit", Value::Null);
    assert_eq!(client.wait(), Some(1));

    let mut client = Client::start();
    assert_eq!(client.wait(), Some(0));
}

#[test]
fn test_lsp_survives_malformed_and_unknown_messages() {
    let mut client = Client::start();

    client.send_raw(b"Content-Length: 5\r\n\r\n{\"a\":");
    let answer = client.receive();
    assert_eq!(answer["error"]["code"], -32700);
    assert_eq!(answer.get("id"), Some(&Value::Null));

    client.send_raw(b"Content-Length: many\r\n\r\n");
    assert_eq!(client.receive()["error"]["code"], -32700);

    client.send(&json!({ "jsonrpc": "2.0", "id": 7 }));
    let answer = client.receive();
    assert_eq!(
        (&answer["id"], &answer["error"]["code"]),
        (&json!(7), &json!(-32600))
    );
    client.send(&json!([1, 2]));
    assert_eq!(client.receive()["error"]["code"], -32600);

    // None of these may be answered: the next message must be the answer to the next request.
    client.notify("workspace/unknown", json!({}));
    client.notify("$/cancelRequest", json!({ "id": 1 }));
    client.notify("textDocument/didOpen", json!({ "textDocument": 3 }));
    client.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI }, "contentChanges": [{ "text": "" }] }),
    );
    client.send(&json!({ "jsonrpc": "2.0", "id": 1, "result": null }));

    assert_eq!(client.error_code("textDocument/hover", json!({})), -32601);
    assert_eq!(client.error_code("$/unknown", json!({})), -32601);
    assert_eq!(
        client.error_code("textDocument/formatting", json!({})),
        -32602
    );
    assert_eq!(
        client.error_code(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": URI } })
        ),
        -32602
    );

    assert_eq!(codes(&client.open(URI, "$a = ;\n")), ["RHP0102"]);
}

#[test]
fn test_lsp_diagnostics_follow_the_document() {
    let mut client = Client::start();

    let document = json!({ "uri": URI, "languageId": "rhp", "version": 4, "text": "$a = ;\n" });
    client.notify("textDocument/didOpen", json!({ "textDocument": document }));
    assert_eq!(
        client.receive_diagnostics(),
        json!({
            "uri": URI,
            "version": 4,
            "diagnostics": [{
                "range": range((0, 5), (0, 6)),
                "severity": 1,
                "code": "RHP0102",
                "source": "rhp",
                "message": "unexpected token `;`, expected expression",
            }],
        })
    );

    assert_eq!(
        client.change(5, "$a = 1;\n"),
        json!({ "uri": URI, "version": 5, "diagnostics": [] })
    );

    let params = client.change(6, "for ($i = 0; $i < 3; $i++) { }\n");
    assert_eq!(params["version"], 6);
    assert_eq!(params["diagnostics"][0]["code"], "RHP0403");
    assert_eq!(params["diagnostics"][0]["severity"], 2);

    client.notify(
        "textDocument/didSave",
        json!({ "textDocument": { "uri": URI } }),
    );
    assert_eq!(client.receive_diagnostics(), params);

    client.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": URI } }),
    );
    assert_eq!(
        client.receive_diagnostics(),
        json!({ "uri": URI, "diagnostics": [] })
    );
    assert_eq!(
        client.error_code(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": URI } })
        ),
        -32602
    );
}

#[test]
fn test_lsp_reports_more_errors_than_the_cli_but_no_cascade() {
    let mut client = Client::start();

    let many = "$x: int = \"s\";\n".repeat(20);
    assert_eq!(client.open(URI, &many).len(), 20);

    let methods = "    public fun m($a: int) -> int { return 1; }\n".repeat(20);
    let broken = format!(
        "class A {{\n    public fun broken() -> int {{ $z = ; return 2; }}\n{}}}\n",
        methods
    );
    let diagnostics = client.open(URI, &broken);
    assert_eq!(
        diagnostics.len(),
        1,
        "follow-up errors were published: {:?}",
        diagnostics
    );
    assert_eq!(diagnostics[0]["range"], range((1, 38), (1, 39)));
}

#[test]
fn test_lsp_columns_are_utf16_for_every_kind_of_diagnostic() {
    let mut client = Client::start();
    // The name of the document, its text, and the code and text of its only diagnostic.
    let cases = [
        // Lexer, parser, type checker, and lint issue.
        ("a.rhp", "$a = \"é😀\"; $b = \"oops", "RHP0002", "\""),
        ("a.rhp", "$a = \"é😀\" + ;\n", "RHP0102", ";"),
        (
            "a.rhp",
            "$a = \"é😀\"; $x: int = \"😀\";\n",
            "RHP0207",
            "\"😀\"",
        ),
        (
            "a.rhp",
            "/* é😀 */ $u = $_GET[\"a\"];\n",
            "RHP0401",
            "$_GET",
        ),
        // The same in a template: inside blocks, inside echoes, and on directives.
        (
            "a.rade.rhp",
            "<p>é😀 <@? $b = \"é😀\" + ; @></p>\n",
            "RHP0102",
            ";",
        ),
        (
            "a.rade.rhp",
            "<p>\n  <@?\n    $z = 1;\n    $s = \"é😀\"; $x: int = \"s\";\n  @>\n</p>\n",
            "RHP0207",
            "\"s\"",
        ),
        ("a.rade.rhp", "<p>é😀 <@!  1 2 @></p>\n", "RHP0102", "2"),
        ("a.rade.rhp", "<p>é😀 <@ 1 2 @></p>\n", "RHP0102", "2"),
        ("a.rade.rhp", "<p>\né😀 @if($a) </p>\n", "RADE0010", "@"),
        ("a.rade.rhp", "<p>\r\né😀 <@ $a </p>\n", "RADE0003", "<"),
    ];
    for (name, text, code, selected) in cases {
        let diagnostics = client.open(&format!("file:///tmp/{}", name), text);
        assert_eq!(codes(&diagnostics), [code], "{:?}: {:?}", text, diagnostics);
        assert_eq!(
            select(text, &diagnostics[0]["range"]),
            selected,
            "{:?}: {:?}",
            text,
            diagnostics
        );
    }
}

#[test]
fn test_lsp_positions_with_crlf() {
    let mut client = Client::start();
    let text = "$a = 1;\r\n$x: int = \"s\";\r\n$y: int = \"t\";\r\n";
    let diagnostics = client.open(URI, text);
    assert_eq!(diagnostics[0]["range"], range((1, 10), (1, 13)));
    assert_eq!(diagnostics[1]["range"], range((2, 10), (2, 13)));
}

#[test]
fn test_lsp_formatting_replaces_the_whole_document() {
    let mut client = Client::start();

    // Variable names and missing types are left alone, unlike in `rhp lint`.
    client.open(URI, "$someName=1;\nif($someName){\n$b=\"é😀\";\n}\n// é😀");
    let expected = "$someName = 1;\nif ($someName) {\n    $b = \"é😀\";\n}\n// é😀\n";
    assert_eq!(
        client.formatting(URI),
        json!([{ "range": range((0, 0), (4, 6)), "newText": expected }])
    );

    client.change(2, expected);
    assert_eq!(client.formatting(URI), json!([]));
}

#[test]
fn test_lsp_formatting_keeps_crlf() {
    let mut client = Client::start();
    client.open(URI, "$a=1;\r\n$b = 2;\r\n");
    let edits = json!([{ "range": range((0, 0), (2, 0)), "newText": "$a = 1;\r\n$b = 2;\r\n" }]);
    assert_eq!(client.formatting(URI), edits);

    client.change(2, "$a = 1;\r\n$b = 2;\r\n");
    assert_eq!(client.formatting(URI), json!([]));
}

#[test]
fn test_lsp_formatting_leaves_broken_code_and_templates_alone() {
    let mut client = Client::start();

    client.open(URI, "$a=1;\n$b=;\n");
    assert_eq!(client.formatting(URI), json!([]));

    // `===` is an error that the formatter would silently turn into `==`.
    client.change(2, "$a=$b===$c;\n");
    assert_eq!(client.formatting(URI), json!([]));

    // The formatter splits `?:`, which then no longer parses.
    client.change(3, "$a = $b ?: 3;\n");
    assert_eq!(client.formatting(URI), json!([]));

    let template = "file:///tmp/page.rade.rhp";
    client.open(template, "$a=1;\n");
    assert_eq!(client.formatting(template), json!([]));
    assert_eq!(client.symbols(template), json!([]));
}

#[test]
#[cfg(unix)]
fn test_lsp_decodes_the_document_uri() {
    let mut client = Client::start();
    // Only the decoded name has the extension of a template.
    let uri = "file:///tmp/a%20b/page%2Erade%2Erhp";
    client.open(uri, "$a=1;\n");
    assert_eq!(client.formatting(uri), json!([]));
}

#[test]
fn test_lsp_document_symbols() {
    let mut client = Client::start();
    let text = r#"/* é😀 */ fun first($a: int = 1) -> int {
    if ($a > 1) { return 2; }
    return $a;
}
const LIMIT = 10;
#[Route("/😀")]
final class User {
    const KIND = "é😀"; public $name: string = "😀";
    private $age: int

    public fun __construct() { }
    /** Doc */
    public fun greet($to: string) -> string { return $to; }
}
interface Named {
    public fun name() -> string;
}
trait Loud {
    public fun shout() -> string { return "a"; }
}
enum Color: string {
    case Red = "r";
    case Blue = "b";
    public fun label() -> string { return "x"; }
}
struct Point {
    x: int,
    y: int
}
fun last() -> void { }
"#;
    client.open(URI, text);
    let symbols = client.symbols(URI);

    // (depth, kind, name, text of the whole range up to the first line break)
    fn flatten(
        text: &str,
        symbols: &Value,
        depth: usize,
        out: &mut Vec<(usize, u64, String, String)>,
    ) {
        for symbol in symbols.as_array().expect("symbols is an array") {
            let name = symbol["name"].as_str().expect("name").to_string();
            assert_eq!(select(text, &symbol["selectionRange"]), name);
            let whole = select(text, &symbol["range"]);
            assert!(
                whole.contains(&name),
                "the range of {} misses its name: {}",
                name,
                whole
            );
            let edges = match whole.split_once('\n') {
                Some((first, rest)) => {
                    format!("{} ... {}", first, rest.lines().last().unwrap_or(""))
                }
                None => whole,
            };
            out.push((depth, symbol["kind"].as_u64().expect("kind"), name, edges));
            flatten(text, &symbol["children"], depth + 1, out);
        }
    }
    let mut found = Vec::new();
    flatten(text, &symbols, 0, &mut found);

    let expected = [
        (0, 12, "first", "fun first($a: int = 1) -> int { ... }"),
        (0, 14, "LIMIT", "LIMIT = 10"),
        (0, 5, "User", "#[Route(\"/😀\")] ... }"),
        (1, 14, "KIND", "const KIND = \"é😀\""),
        (1, 7, "$name", "public $name: string = \"😀\";"),
        (1, 7, "$age", "private $age: int"),
        (1, 9, "__construct", "public fun __construct() { }"),
        (
            1,
            6,
            "greet",
            "public fun greet($to: string) -> string { return $to; }",
        ),
        (0, 11, "Named", "interface Named { ... }"),
        (1, 6, "name", "public fun name() -> string;"),
        (0, 5, "Loud", "trait Loud { ... }"),
        (
            1,
            6,
            "shout",
            "public fun shout() -> string { return \"a\"; }",
        ),
        (0, 10, "Color", "enum Color: string { ... }"),
        (1, 22, "Red", "case Red = \"r\";"),
        (1, 22, "Blue", "case Blue = \"b\";"),
        (
            1,
            6,
            "label",
            "public fun label() -> string { return \"x\"; }",
        ),
        (0, 23, "Point", "struct Point { ... }"),
        (1, 8, "x", "x: int"),
        (1, 8, "y", "y: int"),
        (0, 12, "last", "fun last() -> void { }"),
    ]
    .map(|(depth, kind, name, edges)| (depth, kind, name.to_string(), edges.to_string()));
    assert_eq!(found, expected);

    client.change(2, "fun first() {\n");
    assert_eq!(client.symbols(URI), json!([]));
}

#[test]
fn test_lsp_document_symbols_nest_in_a_namespace_block() {
    let mut client = Client::start();
    let text = "namespace App {\n    fun inner() -> void { }\n}\nfun outer() -> void { }\n";
    client.open(URI, text);
    let symbols = client.symbols(URI);
    assert_eq!(symbols[0]["name"], "App");
    assert_eq!(symbols[0]["range"], range((0, 0), (2, 1)));
    assert_eq!(symbols[0]["children"][0]["name"], "inner");
    assert_eq!(symbols[1]["name"], "outer");
}

#[test]
fn test_lsp_documents_do_not_leak_declarations_into_each_other() {
    let mut client = Client::start();
    // Parsing a static class registers it process-wide, and extending a registered one is an error.
    assert_eq!(
        client.open(URI, "static class Helper { }\n"),
        Vec::<Value>::new()
    );
    let text = "class Helper { }\nclass Child extends Helper { }\n";
    assert_eq!(
        client.open("file:///tmp/other.rhp", text),
        Vec::<Value>::new()
    );
}

#[test]
fn test_lsp_survives_deeply_nested_code() {
    let mut client = Client::start();
    let text = format!("$a = {}1{};\n", "(".repeat(500), ")".repeat(500));
    assert_eq!(client.open(URI, &text), Vec::<Value>::new());
}

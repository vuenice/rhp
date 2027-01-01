//! Lifecycle, document store and message dispatch.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

use crate::collections::FxHashMap;

use super::transport::{Frame, read_frame, write_message};
use super::{analysis, symbols};

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const SERVER_NOT_INITIALIZED: i64 = -32002;

/// `TextDocumentSyncKind.Full`
const SYNC_FULL: u8 = 1;

/// Error answer to a request.
#[derive(Debug)]
struct ResponseError {
    code: i64,
    message: String,
}

impl ResponseError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Uninitialized,
    Running,
    ShutDown,
}

/// An open document, as last sent by the client.
struct Document {
    text: String,
    version: Option<i64>,
}

struct Server<'w, W: Write> {
    output: &'w mut W,
    phase: Phase,
    documents: FxHashMap<String, Document>,
}

/// Serve messages until `exit` or end of input, and return the process exit code.
pub fn serve<R: BufRead, W: Write>(input: &mut R, output: &mut W) -> io::Result<i32> {
    let mut server = Server {
        output,
        phase: Phase::Uninitialized,
        documents: FxHashMap::default(),
    };

    loop {
        let body = match read_frame(input)? {
            Frame::Body(body) => body,
            Frame::Invalid(message) => {
                server.respond_error(Value::Null, ResponseError::new(PARSE_ERROR, message))?;
                continue;
            }
            Frame::Eof => return Ok(0),
        };

        let message: Value = match serde_json::from_slice(&body) {
            Ok(message) => message,
            Err(err) => {
                let error = ResponseError::new(PARSE_ERROR, format!("invalid JSON: {}", err));
                server.respond_error(Value::Null, error)?;
                continue;
            }
        };

        if let Some(exit_code) = server.handle_message(&message)? {
            return Ok(exit_code);
        }
    }
}

impl<W: Write> Server<'_, W> {
    /// Handle one message. Returns the process exit code once the client asks to exit.
    fn handle_message(&mut self, message: &Value) -> io::Result<Option<i32>> {
        let id = message.get("id");
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // The server sends no requests, so a response can only be a stray one.
            if message.get("result").is_none() && message.get("error").is_none() {
                let error = ResponseError::new(INVALID_REQUEST, "message has no method");
                self.respond_error(id.cloned().unwrap_or(Value::Null), error)?;
            }
            return Ok(None);
        };
        let params = message.get("params").unwrap_or(&Value::Null);

        match id {
            None if method == "exit" => {
                return Ok(Some(if self.phase == Phase::ShutDown { 0 } else { 1 }));
            }
            None if self.phase == Phase::Running => self.handle_notification(method, params)?,
            None => {}
            Some(id) if id.is_string() || id.is_number() => {
                match self.handle_request(method, params) {
                    Ok(result) => {
                        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))?
                    }
                    Err(error) => self.respond_error(id.clone(), error)?,
                }
            }
            Some(_) => {
                let error =
                    ResponseError::new(INVALID_REQUEST, "request id must be a number or a string");
                self.respond_error(Value::Null, error)?;
            }
        }
        Ok(None)
    }

    fn handle_request(&mut self, method: &str, params: &Value) -> Result<Value, ResponseError> {
        match (self.phase, method) {
            (Phase::ShutDown, _) => {
                return Err(ResponseError::new(
                    INVALID_REQUEST,
                    "server is shutting down",
                ));
            }
            (Phase::Running, "initialize") => {
                return Err(ResponseError::new(
                    INVALID_REQUEST,
                    "server is already initialized",
                ));
            }
            (Phase::Uninitialized, "initialize") => {
                self.phase = Phase::Running;
                return Ok(initialize_result());
            }
            (Phase::Uninitialized, _) => {
                return Err(ResponseError::new(
                    SERVER_NOT_INITIALIZED,
                    "server is not initialized",
                ));
            }
            (Phase::Running, _) => {}
        }

        match method {
            "shutdown" => {
                self.phase = Phase::ShutDown;
                Ok(Value::Null)
            }
            "textDocument/formatting" => {
                let (uri, document) = self.document(params)?;
                let edits = analysis::formatting_edits(&document.text, &file_name(uri)).map_err(
                    |panic| {
                        ResponseError::new(INTERNAL_ERROR, format!("formatter panicked: {}", panic))
                    },
                )?;
                Ok(edits)
            }
            "textDocument/documentSymbol" => {
                let (uri, document) = self.document(params)?;
                let symbols = symbols::document_symbols(&document.text, &file_name(uri)).map_err(
                    |panic| {
                        ResponseError::new(INTERNAL_ERROR, format!("parser panicked: {}", panic))
                    },
                )?;
                Ok(symbols)
            }
            _ => Err(ResponseError::new(
                METHOD_NOT_FOUND,
                format!("method '{}' is not supported", method),
            )),
        }
    }

    fn handle_notification(&mut self, method: &str, params: &Value) -> io::Result<()> {
        let uri = text_document_uri(params);
        match (method, uri) {
            ("textDocument/didOpen", Some(uri)) => {
                let item = &params["textDocument"];
                let Some(text) = item["text"].as_str() else {
                    return self.ignore(method, "no document text");
                };
                let document = Document {
                    text: text.to_string(),
                    version: item["version"].as_i64(),
                };
                self.documents.insert(uri.to_string(), document);
                self.publish_diagnostics(uri)
            }
            ("textDocument/didChange", Some(uri)) => {
                let changes = params["contentChanges"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                // Only full-text changes are advertised, so a ranged one cannot be applied to anything.
                if changes.iter().any(|change| change.get("range").is_some()) {
                    return self.ignore(
                        method,
                        "incremental change, but the server asked for full text",
                    );
                }
                let Some(text) = changes.last().and_then(|change| change["text"].as_str()) else {
                    return self.ignore(method, "no document text");
                };
                let Some(document) = self.documents.get_mut(uri) else {
                    return self.ignore(method, "document is not open");
                };
                document.text = text.to_string();
                document.version = params["textDocument"]["version"].as_i64();
                self.publish_diagnostics(uri)
            }
            ("textDocument/didSave", Some(uri)) => {
                let Some(document) = self.documents.get_mut(uri) else {
                    return self.ignore(method, "document is not open");
                };
                if let Some(text) = params["text"].as_str() {
                    document.text = text.to_string();
                }
                self.publish_diagnostics(uri)
            }
            ("textDocument/didClose", Some(uri)) => {
                self.documents.remove(uri);
                self.send_diagnostics(json!({ "uri": uri, "diagnostics": [] }))
            }
            _ => Ok(()),
        }
    }

    /// Look up the open document a request is about.
    fn document<'a>(&'a self, params: &'a Value) -> Result<(&'a str, &'a Document), ResponseError> {
        let uri = text_document_uri(params)
            .ok_or_else(|| ResponseError::new(INVALID_PARAMS, "missing textDocument.uri"))?;
        let document = self.documents.get(uri).ok_or_else(|| {
            ResponseError::new(INVALID_PARAMS, format!("document '{}' is not open", uri))
        })?;
        Ok((uri, document))
    }

    fn publish_diagnostics(&mut self, uri: &str) -> io::Result<()> {
        let Some(document) = self.documents.get(uri) else {
            return Ok(());
        };
        let diagnostics = analysis::diagnostics(&document.text, &file_name(uri));
        let mut params = json!({ "uri": uri, "diagnostics": diagnostics });
        if let Some(version) = document.version {
            params["version"] = json!(version);
        }
        self.send_diagnostics(params)
    }

    fn send_diagnostics(&mut self, params: Value) -> io::Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": params,
        }))
    }

    fn respond_error(&mut self, id: Value, error: ResponseError) -> io::Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": error.code, "message": error.message },
        }))
    }

    fn send(&mut self, message: &Value) -> io::Result<()> {
        write_message(self.output, message)
    }

    /// A notification has no answer, so an unusable one is only reported on stderr.
    fn ignore(&self, method: &str, reason: &str) -> io::Result<()> {
        eprintln!("rhp lsp: ignored {}: {}", method, reason);
        Ok(())
    }
}

fn initialize_result() -> Value {
    json!({
        "capabilities": {
            "positionEncoding": "utf-16",
            "textDocumentSync": {
                "openClose": true,
                "change": SYNC_FULL,
                "save": { "includeText": false },
            },
            "documentFormattingProvider": true,
            "documentSymbolProvider": true,
        },
        "serverInfo": { "name": "rhp", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn text_document_uri(params: &Value) -> Option<&str> {
    params["textDocument"]["uri"].as_str()
}

/// File name the compiler passes expect: the decoded path of a `file:` URI, otherwise the URI itself.
fn file_name(uri: &str) -> String {
    url::Url::parse(uri)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .map_or_else(
            || uri.to_string(),
            |path| path.to_string_lossy().into_owned(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn file_uris_are_percent_decoded() {
        assert_eq!(
            file_name("file:///tmp/a%20b/%C3%A9%F0%9F%98%80%23.rhp"),
            "/tmp/a b/é😀#.rhp"
        );
        assert_eq!(file_name("untitled:Untitled-1"), "untitled:Untitled-1");
        assert_eq!(file_name("not a uri"), "not a uri");
    }
}

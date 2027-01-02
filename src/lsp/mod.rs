//! Language Server Protocol implementation (`rhp lsp`).
//!
//! A synchronous JSON-RPC 2.0 server over stdio. Every document is kept in memory and re-analysed
//! as a whole on each change, with the same passes as `rhp check`, `rhp lint` and the parser:
//! - diagnostics from [`crate::diagnostic::check_source`]
//! - formatting from [`crate::lint::format_source`]
//! - document symbols from the AST

mod analysis;
mod server;
mod symbols;
mod transport;

use std::{io, thread};

/// Stack of the serving thread. The parser and the type checker recurse once per nesting level and
/// per chained operator, and a stack overflow cannot be caught: it would end the server.
const STACK_BYTES: usize = 256 * 1024 * 1024;

/// Serve one client over stdin/stdout until `exit` or end of input, and return the process exit code.
pub fn run_stdio() -> i32 {
    let served = thread::Builder::new()
        .name("rhp-lsp".to_string())
        .stack_size(STACK_BYTES)
        .spawn(|| server::serve(&mut io::stdin().lock(), &mut io::stdout().lock()))
        .and_then(|server| {
            server
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("server thread panicked")))
        });
    match served {
        Ok(code) => code,
        Err(err) => {
            eprintln!("rhp lsp: {}", err);
            1
        }
    }
}

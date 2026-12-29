# RHP Engineering & Code Review Guidelines

Distilled from RHP's architecture and Rust runtime safety practices (inspired by `oven-sh/bun`'s `REVIEW.md`).

---

## 1. Error Handling & Panic Safety
- **User-reachable failures are recoverable errors, never panics.** Anything reachable from RHP scripts, HTTP/WebSocket bytes, CLI arguments, environment variables, or filesystem I/O must return `Result` / `RuntimeError` / `ParseError` / `TypeError` — never `.unwrap()`, `.expect()`, `panic!()`, or `unreachable!()`.
- **Do not add `panic = "abort"` to `Cargo.toml` unless `catch_unwind` boundaries are removed.** `VmEngine`, `worker`, `expand`, `main`, and `opaque_handle` rely on `std::panic::catch_unwind` for fiber/request isolation.
- **Never swallow failures or signal success on error.** Avoid `let _ = ...` on fallible I/O or lock acquisitions unless the discard is intentional and safe. `unused_must_use = "deny"` is enforced in `Cargo.toml`.

## 2. Untrusted Input & Protocol Parsing
- **Treat all size/index/length arithmetic on network or file bytes as adversarial.**
  - Use `checked_add` / `checked_mul` before slicing or allocating from `Content-Length`, WebSocket frame lengths, or archive headers.
  - Enforce maximum header and body limits *before* allocating buffers.
  - Validate bounds before indexing (`slice.get(...)`, never unchecked `slice[i]` on external input).
- **Enumerate degenerate inputs**: empty strings, lone `.`, `..`, NUL bytes, CRLF vs LF, IPv6 literals, `i64::MIN` / `i64::MAX`, `NaN`, and `±Infinity`.

## 3. Memory, Arenas & Fibers (`corosensei`)
- **Pair every acquisition with its release at the acquisition site.** Use RAII (`Drop`) guards before any fallible call; disarm only after ownership transfers.
- **Never leak fiber-local state across requests.** Any new thread-local or per-request state in `src/vm/facade.rs` or `src/vm/engine.rs` must be swapped in `FiberRequestContext` on suspend/resume and cleared on request reset.
- **Do not hold `RefCell` borrows across fiber yields or user callbacks.** Yielding while a `RefCell` is borrowed causes re-entrant `BorrowMutError` panics when another fiber runs on the same worker thread.
- **Arena lifetimes must never be `'static`.** Allocations tied to `RequestArena` must borrow from the arena lifetime or be explicitly copied out before `drop_request()`.
- **`unsafe` blocks require a `// SAFETY:` comment** explaining the exact invariant that makes the operation sound (`clippy::undocumented_unsafe_blocks = "deny"`).

## 4. Collections & Hashing
- **Use [`src/collections.rs`](src/collections.rs) (`FxHashMap`, `FxHashSet`, `FxIndexMap`, `ObjectPool`) for internal compiler, IR, type-system, and runtime tables** instead of SipHash (`std::collections::HashMap`).
- **Keep randomized hashing (`std::collections::HashMap` / `indexmap::IndexMap`) for user-controlled collections** (`PhpValue::HashMap`, `PhpValue::Dict`) where untrusted keys could trigger HashDoS.
- **Reuse buffers on hot paths** via `ObjectPool` or `ArenaPool` rather than allocating per-request `Vec`/`String` buffers.

## 5. Compiler, Type System & Diagnostics
- **One source of truth; update every consumer atomically.** When adding an `OpCode`, `ExprKind`, `StmtKind`, `RhpType`, or `DiagnosticCode`, audit every `match` arm, IR lowerer, VM dispatch, JIT compiler, and migration rule.
- **Preserve structured JSON diagnostics.** All compiler, linter, and runtime diagnostics must carry accurate `Span`s and machine-readable codes.

## 6. Testing & Verification
- **Every behavioral change ships an automated test in the same PR.**
  - Bug fixes must include a regression test that fails without the fix and passes with it.
  - Assert specific error kinds/codes and exact normalized output — avoid bare `is_err()` when a specific `RuntimeErrorKind` / `TypeErrorKind` is expected.
  - Run `cargo check --tests` and the relevant integration/unit test suites after the final edit.

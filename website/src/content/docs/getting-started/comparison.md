---
title: "Comparison"
description: "How RHP compares to Rust, JavaScript, Python, Go, PHP, Dart, and TypeScript."
section: "Getting Started"
order: 2
---

> **Note:** If you want to see benchmark comparisons, please check out [RHP Benchmarks](https://github.com/vuenice/rhp-examples/blob/main/benchmarks/README.md).

---

## RHP vs Rust

### Does RHP take time for compilation and disk space like Rust?

**No — normal `.rhp` apps do not have this problem.**

* **No `cargo` / `rustc` in the `.rhp` pipeline:** `rhp` never transpiles `.rhp` to Rust and never invokes `cargo` or `rustc` at runtime or build time.
* **In-memory compilation & execution:** Both `rhp run dev` (`RunMode::Dev`) and `rhp run build` (`RunMode::Build`) compile `.rhp` source in memory and execute it on `VM`:
  * `RunMode::Dev` disables JIT and reloads `ServerStateProvider::Dev` in memory when file `mtime` changes—no binary is written to disk.
  * `RunMode::Build` enables the in-memory Cranelift JIT with `opt_level: 2`—still no output binary or `target/` directory.
* **Precompiled runtime:** The Tokio/HTTP runtime and built-in facades are already compiled into the `rhp` binary.
* **Minimal disk writes:** The only compilation-related disk writes for normal `.rhp` apps are small compiled `.rhp` view files in the Rade view cache.

**Where it *does* still apply:**
1. **Building `rhp` itself** from source (`cargo build` / `target/`).
2. **Building Tier 2 native Rust plugins** (`cdylib` crates scaffolded with a `Cargo.toml`)—that only affects plugin authors compiling Rust crates with `cargo`, not `.rhp` app users (and direct `.rs` imports are disallowed).

### Does RHP support Rust-like scalar data types?

Yes, but you or an agent don't have to write them in the beginning—you or an agent can write them later when doing improvements, and beginners don't have to understand them either because they are written separately above the statement as a contract.

---

## RHP vs JavaScript

### Does RHP support statements without semicolons like JS?

Yes, but the mandatory linter will automatically put those in place.

---

## RHP vs Python

### Does RHP support mandatory indentation like Python?

Yes, but you don't have to put it manually—the mandatory linter will automatically apply the respective indentation, as it is the most important thing for code review, and the compiler will read code irrespective of indentation.

---

## RHP vs Go

### Does RHP support Go-like error handling?

Yes, by using `@` you can produce Go-like `[resp, fail]` tuples.

---

## RHP vs PHP

### Does RHP support PHP-like Object-Oriented Programming (OOP)?

Yes, RHP supports full OOP like PHP—classes, traits, inheritance, `interface`, `abstract`, `final`, and `readonly`—and on top of that, RHP also gives you `shared class` for safely sharing boot-time state across workers, along with `enum` and `struct`.

---

## RHP vs Swoole

### Does RHP come with a multi-core, multi-process, and multi-thread runtime like Swoole?

Yes, RHP ships a runtime just like Swoole in the same binary, without needing any external PHP extensions or a separate web server. It uses a master supervisor, pre-forked workers, and a multi-threaded Tokio async runtime to use all your CPU cores.

On top of that, RHP is memory-safe by design with a new concept called `shared class`: things like database connection pools or read-only configuration are created once when the app boots and safely shared across all worker threads, while normal request variables stay strictly isolated per request and are cleaned up automatically so one request can never leak data into another.

---

## RHP vs Dart

### Does RHP support Dart-like synchronous and asynchronous execution?

Yes, RHP follows Dart-like synchronous execution so your migrated PHP code behaves the same. The normal helper facades (`DB`, `File`, and `Http`) run blocking synchronous code because that is what is required most of the time in backend development, and in cases where you require asynchronous execution, you can use `Future`, `ADB`, `AFile`, and `AHttp`.

---

## RHP vs TypeScript

### Does RHP support strict type checking like TypeScript?

Yes, but you or an agent don't have to declare everything obvious. The mandatory linter automatically picks obvious types based on your intent from the code. Declaring types with variable declarations and function parameters is mandatory, but for nested complex types you don't have to write them inline—you or an agent can write them at the time of improvements on a separate line as a contract for better readability.

---

## RHP vs Zero (AI-Friendly Tooling)

### Does RHP give errors in JSON or JSONL format like Zero?

Yes. `rhp check --json` (or `--format=json`) emits **NDJSON / JSONL** (one JSON object per line) with diagnostic codes, exact spans, and machine-applicable fixes. It also supports `--format=json-short`, a minimized JSONL stream designed to save AI agent token budgets, plus `--fix` to auto-apply safe edits.

### Can AI agents learn RHP without reading huge documentation?

Yes. Running `rhp spec --agent` outputs a compact, canonical language specification (~2–4k tokens, in Markdown or `--format=json`) covering grammar, types, built-in facades, and error ranges. You can also generate or update a slim `AGENTS.md` in your project root with `rhp spec --write-agents`.

### Can AI agents inspect codebases, explain errors, and run tests in JSON?

Yes. RHP is built with an agent-first CLI workflow:
* `rhp inspect --json` maps all functions, classes, structs, enums, interfaces, contracts, and tests in a file or directory as structured JSON.
* `rhp explain <CODE>` (e.g., `rhp explain RHP0201`) gives a clear explanation and fix for any diagnostic code.
* `rhp test --json` runs colocated `test "name" { ... }` blocks and outputs structured JSON results.

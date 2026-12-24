# Contributing to RHP

Thank you for your interest in contributing to **RHP**! We welcome contributions to the compiler, VM, runtime, standard library facades, CLI tooling, migration engine, and documentation.

Please read our [Code of Conduct](CODE_OF_CONDUCT.md) before participating.

---

## Development Prerequisites

* **Rust Toolchain:** Rust 2024 edition (`1.85+` recommended via `rustup`)
* **Git**
* **Linux GUI dependencies** (only required if building/testing `playground/` on Linux):
  ```bash
  sudo apt-get install -y \
    libwebkit2gtk-4.1-dev \
    libssl-dev \
    libayatana-appindicator3-dev \
    librsvg2-dev \
    libxdo-dev
  ```

---

## Building & Running Tests

```bash
git clone https://github.com/vuenice/rhp.git
cd rhp

# Build the RHP compiler & CLI
cargo build

# Run the full test suite
cargo test

# Run a specific integration test file
cargo test --test jit_integration_tests

# Run Playground tests (optional)
cd playground && cargo test
```

Before opening a pull request, please ensure formatting and lints pass cleanly:

```bash
cargo fmt --check
cargo clippy --all-targets
```

---

## Repository Architecture (`src/`)

| Directory | Responsibility |
| :--- | :--- |
| `src/lexer/` | Logos DFA zero-copy lexer and token definitions |
| `src/parser/` | Pratt expression parser and statement parsing |
| `src/ast/` | Abstract Syntax Tree node definitions |
| `src/type_system/` | Static type checker and inference |
| `src/lint/` | Intent-aware linter, auto-formatter, and JSON diagnostics |
| `src/diagnostic/` | Structured error/warning formatting (`MERR` codes) |
| `src/expand/` | Comptime/macro expansion and caching |
| `src/ir/` | Intermediate representation lowering |
| `src/jit/` | Cranelift JIT compiler backend |
| `src/vm/` | Register bytecode VM |
| `src/runtime/` | Async runtime, RHPM process supervisor, and stdlib facades |
| `src/pkg/` | Integrated package manager (`rhp.toml` & lockfile) |
| `src/telemetry/` | OpenTelemetry tracing and metrics |
| `tests/` | End-to-end integration tests |
| `website/` | Astro documentation website (`https://vuenice.github.io/rhp/`) |

---

## Pull Request Guidelines

1. **Keep PRs Focused:** Each PR should address a single logical bug fix, feature, or refactor.
2. **Add Tests:** Parser, type-system, VM, JIT, and facade changes must include integration tests in `tests/`. Verify parity across AST dev mode, Bytecode VM, and JIT where applicable.
3. **Update Diagnostics & Docs:** If you add or change compiler/lint error codes or user-facing CLI flags, update the corresponding documentation in `website/src/content/docs/`.
4. **Migration Support:** Breaking language or standard-library changes must include a deterministic migration rule in `rhp migrate` (or an explicit rationale if not automatable).
5. **License:** All contributions are licensed under the [MIT License](LICENSE).

---

## Language & Architecture Proposals (RFCs)

For significant changes to RHP syntax, type-system semantics, runtime behavior, or package specification:

1. Open a GitHub Discussion or Issue (or discuss in [Discord](https://discord.gg/DdCn4ySEv)) to gather early feedback.
2. Author a design proposal in `docs/` (following the style of `docs/rfc-rhp-package-specification.md`) detailing motivation, specification, edge cases, and migration impact.
3. Link the proposal in your tracking issue and PR.

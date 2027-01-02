---
title: "Editor Setup & LSP"
description: "Use the rhp lsp language server in Neovim and other editors, and see which editor integrations are planned."
section: "Tooling"
order: 4
---

## Language Server (`rhp lsp`)

The `rhp` binary includes a language server. An editor starts `rhp lsp` and talks to it over stdin and stdout; there is nothing else to install, as long as `rhp` is on your `PATH`.

| Feature | Notes |
| :--- | :--- |
| Diagnostics | The syntax, type, and contract errors of `rhp check`, updated as you type, from the unsaved text |
| Formatting | Indentation, spacing, braces, and semicolons only. Unlike `rhp lint`, it never renames identifiers or adds types |
| Document symbols | Outline of functions, classes, interfaces, traits, enums, structs, constants, and their members |

Good to know:

- A document that does not parse is not formatted, and its outline is empty until the syntax error is fixed.
- A document is also left unformatted when the formatted code would not parse.
- Rade templates (`.rade.rhp`, `.rade`) get diagnostics, but no formatting and no outline.
- Documents are checked one at a time, as `rhp check <file>` does.
- Hover, completion, and go to definition are not available yet.

---

## Neovim

Neovim does not know the `.rhp` extension, so register the file type first:

```lua
vim.filetype.add({ extension = { rhp = "rhp" } })
```

On Neovim 0.11 or later, define the server and enable it. No plugin is needed:

```lua
vim.lsp.config("rhp_lsp", {
  cmd = { "rhp", "lsp" },
  filetypes = { "rhp" },
  root_markers = { "rhp.toml", ".git" },
})
vim.lsp.enable("rhp_lsp")
```

On older versions, use `nvim-lspconfig`. `rhp_lsp` is not one of its built-in servers, so register it before calling `setup`:

```lua
local configs = require("lspconfig.configs")
local util = require("lspconfig.util")

if not configs.rhp_lsp then
  configs.rhp_lsp = {
    default_config = {
      cmd = { "rhp", "lsp" },
      filetypes = { "rhp" },
      root_dir = util.root_pattern("rhp.toml", ".git"),
      single_file_support = true,
    },
  }
end

require("lspconfig").rhp_lsp.setup({})
```

To format on save, add:

```lua
vim.api.nvim_create_autocmd("BufWritePre", {
  pattern = "*.rhp",
  callback = function()
    vim.lsp.buf.format()
  end,
})
```

---

## Porta

[Porta](https://github.com/janalis/porta) is a terminal IDE for PHP projects. Since v0.2.8 it knows `.rhp` files: it can run them, and highlights them when its bundled `tempest` plugin is on.

Its bundled `rhp` plugin lints and fixes the current file with `rhp lint`. To use it, turn on **rhp** under **Settings → Plugins**. For diagnostics as you type, **Reformat File**, and document symbols, also turn on **Language server** on the same page: Porta then starts `rhp lsp`.

See the [plugin's guide](https://janalis.github.io/porta/plugins/rhp/).

---

## Other Editors

Any editor with a generic LSP client can use the server:

- **Command:** `rhp lsp` (extra arguments such as `--stdio` are accepted and ignored)
- **Transport:** stdin and stdout
- **Files:** `.rhp`
- **Project root:** the directory that contains `rhp.toml`, otherwise the repository root

---

## Planned

The following integrations are planned and not available yet.

### Visual Studio Code

An **RHP Language Tools** extension (`vuenice.rhp-vscode`), with:

- TextMate syntax highlighting for `.rhp` files.
- Real-time diagnostics and format on save.
- Snippets for `list`, `dict`, `set`, `Future::all`, and `shared class`.

### Tree-sitter Grammar

A Tree-sitter grammar for RHP (`vuenice/rhp-treesitter`), for syntax highlighting in Neovim and other editors.

### Debug Adapter Protocol (DAP)

A DAP server in development mode, for setting breakpoints, inspecting local variables, and evaluating expressions while a script runs.

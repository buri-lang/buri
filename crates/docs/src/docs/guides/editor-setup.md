# Set up your editor

`buri lsp` runs a language server over stdin and stdout for `.buri`, `BUILD.buri`, and `REPO.buri` files.

It runs the same analysis as `buri build`; see [`buri docs cli lsp`](../reference/cli/lsp.md) for the full feature list.

## Zed

Install the dev extension from `editors/zed` via Zed › Extensions › *Install Dev Extension*. Zed compiles the extension using the wasm target:

```text
rustup target add wasm32-wasip2
```

The extension launches `buri lsp` from your `PATH` and registers **Buri** (`.buri`) and **Buri Build** (`BUILD.buri`, `REPO.buri`). Enable semantic tokens in `settings.json` to distinguish locals, parameters, functions, and methods:

```json
{
  "languages": {
    "Buri": {
      "semantic_tokens": "combined"
    }
  }
}
```

See `editors/zed/README.md` for token styling and troubleshooting.

## Any other editor

Configure your LSP client to run `buri lsp` for `*.buri` with the directory containing `REPO.buri` as the workspace root:

```json
{
  "command": ["buri", "lsp"],
  "filetypes": ["buri"],
  "root_markers": ["REPO.buri"]
}
```

`buri lsp` takes no flags or config files. Keep stdout dedicated to the LSP protocol (logs go to stderr); the server handles requests sequentially.

## Syntax highlighting without the server

Build `editors/tree-sitter-buri` (`.buri`) and `editors/tree-sitter-buri-build` (`BUILD.buri`, `REPO.buri`) for standalone syntax highlighting. Tests keep `editors/tree-sitter-buri/grammar.js` in sync with `crates/docs/src/docs/grammar.ebnf`.

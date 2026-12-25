---
name: buri-cli
description: Use when running buri CLI commands (build, test, run, format, lint, verify, gen, query, docs) or looking up diagnostic codes.
---

# Buri CLI

One binary handles building, testing, running, formatting, linting, verification, build-file generation, graph queries, docs, and LSP. The only repository configuration file is `REPO.buri`.

Commands accept target labels (`//lib/money`) and recursive patterns (`//lib/...`, `//...`). Without targets, commands run on `//...` from any directory. Every command is safe to run concurrently.

## First session

```
buri --help                    # command and global flag list
buri docs                      # all shipped docs and stdlib modules
buri query 'deps(//...)'       # inspect workspace dependency graph
buri build //...               # compile and type-check everything
buri test //...                # build and run all test suites
buri lint //...                # run static and build-graph checks
buri verify //...              # verify contracts, invariants, and termination
buri format --check            # verify canonical formatting
```

## Commands and exit codes

| Command | Purpose |
|---|---|
| `buri init [dir]` | Scaffold `REPO.buri`, library, binary, test suite, `.gitignore`, and agent skills |
| `buri build [targets]` | Compile targets (type-checks libraries; writes binaries to `.buri/out/`) |
| `buri test [targets]` | Compile and run test suites (see `buri-testing`) |
| `buri run <target> [-- args]` | Build and run one binary with real host authority, or serve a web page |
| `buri format [paths/targets]` | Format `.buri` and `BUILD.buri` files canonically |
| `buri lint [targets]` | Run hygiene and build-graph checks (see `buri-build` for `REPO.buri` config) |
| `buri verify [targets]` | Statically verify contracts, invariants, and termination |
| `buri gen [targets]` | Regenerate sorted `sources` and `dependencies` in existing `BUILD.buri` files |
| `buri query <expr>` | Inspect the build graph (`deps`, `rdeps`, `path`, `tags`, `platforms`, `sources`) |
| `buri docs [topic]` | Read language, build, CLI, error, lint, and stdlib docs offline |
| `buri add skills [dir]` | Install or refresh `buri-*` skills under `.agents/skills/` |
| `buri lsp` | Start language server over stdio |
| `buri clean` | Remove `.buri/out/`, `.buri/cache/`, `.buri/link/`, and root `out` symlink (`--outputs` keeps cache) |
| `buri version` | Print toolchain version (`--verbose` adds binary ID; `--self-check` checks stdlib) |

Exit codes: `0` success, `1` build/lint/test/verify failure, `2` invalid CLI invocation or unparseable build file.

Run `buri docs cli <command>` for each command's full flag table and behavior.

## Key flags for agents

- **Global flags:** `--verbose`, `--color[=never]` (or `NO_COLOR`), and `--error-format=json` (one JSON diagnostic per line on stderr).
- **Low-token output:** `--dense` keeps only headings and examples in `buri docs`, and omits long explanations under diagnostics on `build`, `test`, `run`, `lint`, and `verify`.
- **Machine-readable docs:** Use `--format=json` on `buri docs`, or run `buri docs manifest` for all doc IDs.
- **Build modes and debugging:** `--release`, `--debug`, `--output=<selector>`, `--explain`, and `--force` (`build`, `test`, `run`, `verify`).
- **Gates and fixes:** `buri format --check`, `buri gen --check`, and `buri lint --fix` (applies mechanical fixes without reformatting).
- **Test flags:** `--filter=<substring>`, `--coverage[=branch|mcdc]`, `--update`, and `--watch`.

## Docs and diagnostic lookup

Look up `[code]` errors, lints, and standard library modules directly from the binary before hand-rolling helpers:

```
buri docs error type-mismatch          # full error page and minimal reproduction
buri docs error                        # list all compiler and build error codes
buri docs lint unused-import           # full lint page
buri docs lint                         # list all lint codes
buri docs core/list                    # module API docs from source
buri docs core/list.map                # single item docs
buri docs search compare ints          # search all docs and stdlib by intent
```

For full CLI flag semantics, diagnostic JSON schema, and command details, run `buri docs reference/cli` or `buri docs cli <command>`.

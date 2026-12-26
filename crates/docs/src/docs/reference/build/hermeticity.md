# Hermeticity, actions, and the cache

Builds of the same commit produce byte-identical artifacts on any machine because every build action declares all of its inputs.

## Actions

A build is a directed graph of five pure actions:

| Action | Inputs | Outputs |
|---|---|---|
| `generate` | Tool artifacts and declared input files for [`generators`](./generators.md) | Generated modules with input source spans |
| `interface` | A library's `lib.buri` and dependency `interface` outputs | `<lib>.bi` (exported names and full types) |
| `compile` | Target sources, `generate` output, dependency `interface` outputs, and platform | `<target>.bo` (compiled module set) |
| `link` | `compile` outputs of a binary and its transitive dependencies | An executable or `.mjs` bundle |
| `test` | Suite `compile` output, target `compile` output, and `test` dependency `compile` outputs | Pass/fail record and captured output |

Native binaries add a `codegen` action per module. Its key hashes the lowered intermediate representation, so editing comments reuses cached object files.

Top-level signatures are mandatory ([`language/functions.md`](../../language/functions.md)). As a result, `interface` parses only `lib.buri` and its re-exports, and editing a function body skips rechecking dependents.

## Language-enforced hermeticity

Buri enforces purity in the type system instead of using an operating-system sandbox, namespace, or seccomp filter:

- Ambient reads go only through `$host_*` intrinsics.
- Only `main` receives a production host ([`language/programs.md`](../../language/programs.md)). Importing `"platform/host"` outside a platform's `platform.buri` fails with `host-import-outside-platform`.
- Tests receive deterministic fakes: an in-memory filesystem, a fixed clock, seeded `Random` and `Entropy`, and an explicit `Environment` ([`testing.md`](./testing.md)).
- Generators receive only `Allocator`, `Stdin`, and `Stdout`.
- Spawned `test` and `generate` processes start with `TZ=UTC` and `SOURCE_DATE_EPOCH=0`. Host locale and timezone settings cannot affect outputs.

`buri run` executes outside the build graph and uses the real host environment and filesystem.

## Cache keys

Every action key hashes all inputs that affect its output:

```
key = H(
  action_kind,              // interface | compile | codegen | link | test
  toolchain_identity,       // linker ID or hash of the buri binary
  build_mode,               // --release / --debug
  platform, variant, entry, // target configuration
  rule_identity,            // label, rule kind, and ordered source paths
  H(content of each input file),
  key(each input action),   // dependency interfaces enter as keys
)
```

- Keys hash file contents and repository-relative paths, ignoring timestamps and checkout directories.
- Editing inside `//` comments, `///` doc comments, or trailing whitespace preserves token positions and reuses cached artifacts without re-lowering. Moving a token to another line or column re-lowers because aborts record source positions.
- Platform, variant, and entry belong to the key. Tags affect policy checks only and never invalidate compiled outputs.
- Plain builds cache outputs skipped as unsupported on the current host until their sources change.
- Keys include the running `buri` executable's binary build ID, LLVM identity, and linker identity. Rebuilding `buri` clears stale `.buri/cache/` entries automatically.
- Cached outputs live under `.buri/cache/`. Staged native link objects live under `.buri/link/<link-key>/`.
- Writers stage temp files and rename them atomically. Concurrent `buri` commands share the cache safely without locks.

Run `buri clean` to drop `.buri/cache/` and `.buri/link/`, or `buri clean --outputs` to drop only `.buri/out/`.

## Incrementality

For `//cmd/server` -> `//lib/ledger` -> `//lib/money`:

| Edit | Actions rerun |
|---|---|
| Comment in `lib/money/parse.buri` | None (AST hash ignores comments) |
| Function body in `lib/money/parse.buri` | `compile(//lib/money)` and downstream `link` (JS binaries that do not call the function reuse cached minified output) |
| Signature in `lib/money/lib.buri` | `interface(//lib/money)`, downstream `compile`, and `link` |
| New file in `sources` (unexported) | `compile(//lib/money)` and downstream `link` |
| `tag` change on `//lib/store` | Tag policy check only |
| Rebuilt `buri` toolchain | All actions |
| Test file | `compile` and `test` for that suite |
| `test/__snapshots__` golden | `test` for every suite in that package (`.diff.png` files rerun nothing) |
| File in `test { dependencies }` | Affected suite `test` and production dependents |

## Reproducibility

Byte-identical artifacts across machines and checkouts rely on three toolchain invariants:

- **Deterministic code generation:** Maps iterate in sorted key order. Monomorphization follows source order. Symbol names derive from labels and module paths.
- **Deterministic evaluation:** Fixed evaluation order prevents target-dependent constant folding ([`language/evaluation.md`](../../language/evaluation.md)).
- **No host metadata:** Outputs and debug info omit hostnames, usernames, timestamps, and absolute paths.

Run `buri build --check-reproducible` to build twice in separate directories and verify byte identity. See [Reproducible builds](../../guides/reproducibility.md) for `--check-reproducible` and `--explain` workflows.

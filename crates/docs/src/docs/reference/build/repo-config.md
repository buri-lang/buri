# `REPO.buri`

`REPO.buri` marks the repository root and configures tags, lint policy, custom languages, and an optional cache directory using `buri.build.v1.RepoConfig` ([`schema/repo.proto`](../schema/repo.proto)).

Every `//` label and module path resolves against the nearest ancestor `REPO.buri`. Nested subdirectories with their own `REPO.buri` form separate repositories that `//...`, `buri format`, and `buri lint` never enter.

```textproto schema=repo
# REPO.buri
tag {
    name: "server"
    doc: "runs on infrastructure we operate"

    forbids {
        tags: ["client"]
    }

    requires {
        backends: [NATIVE]
    }
}

tag {
    name: "client"
    doc: "ships to a user's machine or browser"
}

lint {
    check_during_build: true
    fail_on_finding: true
}

language {
    name: "jsonc"
    extensions: [".code-workspace"]
}
```

## `tag`

Declares the repository's closed tag vocabulary and its policy rules ([`tags.md`](./tags.md)):

| Field | Meaning |
|---|---|
| `forbids { tags: [...] }` | Tags forbidden from sharing a dependency closure. Symmetric. |
| `forbids { backends: [...], platforms: [...] }` | Backends and platforms forbidden for targets carrying this tag. |
| `requires { backends: [...], platforms: [...] }` | Whitelist of allowed backends and platforms. Unset allows all. |

Undeclared or duplicate tag names fail validation. Bundled platforms (`native`, `node`, `web`), `Backend`, and `native` variants are built into the toolchain and need no declaration.

## `lint`

```textproto schema=repo
lint {
    check_during_build: true
    fail_on_finding: true

    rules {
        default: ENABLED

        hand_rolled_hex_digits: false
        ignored_result: false
    }
}
```

| Field | Meaning |
|---|---|
| `check_during_build` | Run lints during `buri build` and `buri test`. Default `false`. |
| `fail_on_finding` | Fail the command on any lint finding. Default `false`. |
| `rules` | Toggle individual lint rules. Defaults to every rule except `no-comments`. |

Neither `check_during_build` nor `fail_on_finding` affects `buri lint`, which always exits nonzero on findings.

### `rules`

Each lint code is a boolean field using underscores instead of hyphens, falling back to `default` (`ENABLED` when omitted). Use `default: DISABLED` for an allow list:

```textproto schema=repo
lint {
    check_during_build: true

    rules {
        default: DISABLED

        unused_import: true
        unused_variable: true
    }
}
```

[`no-comments`](../lints/no-comments.md) stays off unless explicitly set to `no_comments: true`. Unknown rule names fail with [`build-unknown-field`](../errors/build-unknown-field.md). Settings apply across `buri lint`, `check_during_build`, and the language server, and commands print which rules are disabled (or enabled under `default: DISABLED`):

```
REPO.buri turns off 2 of 24 lint rules: hand-rolled-hex-digits, ignored-result
```

Per-directory exemptions and suppression comments do not exist.

## `language`

File extensions determine how `buri build`, `buri test`, `buri lint`, `buri format`, and the editor check and format files listed in `inputs`. Built-in languages are `json` (`.json`), `jsonc` (`.jsonc`), `json5` (`.json5`), `proto` (`.proto`), and `textproto` (`.txtpb`, `.textproto`).

Add extensions to a built-in language:

```textproto schema=repo
language {
    name: "jsonc"
    extensions: [".code-workspace"]
}
```

Or register a custom language with its [tools](./tools.md):

```textproto schema=repo
language {
    name: "lines"
    extensions: [".lines"]
    check: "//tools/lines"
    format: "//tools/lines"
}
```

| Field | Meaning |
|---|---|
| `name` | Language name. Required. |
| `extensions` | File extensions with leading dots. |
| `check`, `format`, `generate` | `//tools/...` rule or built-in tool name implementing that entry point. Forbidden on built-in languages ([`built-in-language-tool`](../errors/built-in-language-tool.md)). |

- `check` runs before generators read a file; `format` runs in `buri format` and the editor. `generate` is validated on load, while `generators` entries still name their own tool.
- Missing tools or entry points fail with [`unknown-tool`](../errors/unknown-tool.md) or [`tool-missing-entry-point`](../errors/tool-missing-entry-point.md).
- Duplicate extensions or languages fail with [`duplicate-extension`](../errors/duplicate-extension.md) or [`duplicate-language`](../errors/duplicate-language.md).
- Built-in languages keep their built-in checks ([`guides/json.md`](../../guides/json.md)).

## `cache_directory`

```textproto schema=repo
cache_directory: "~/.cache/buri/my-repo"
```

Overrides `.buri/cache` so multiple git worktrees can share one build cache. A leading `~/` expands to `HOME`, relative paths resolve from the repository root, and an empty or omitted value uses `.buri/cache`. `buri clean` removes the configured cache directory.

## What is not here

- Toolchain pins: nothing fetches a toolchain; run `buri version --verbose` for the binary identity.
- Repository `name`: labels resolve from `//` and artifacts use package directory names ([`build-files.md`](./build-files.md#labels)).
- Defaults blocks: visibility always defaults to private, and test timeouts belong on each `test` block.
- Per-file suppressions or `severity`: [`rules`](#rules) toggles rules repository-wide, and `fail_on_finding` controls build failure.
- Compiler flags: source files keep identical semantics across every repository.
- Dependency lockfiles: builds use only the local repository and `core/*`.
- Build profiles: pass `--release` on the CLI, where it enters the cache key.
- Environment variables: build actions run with an explicit minimal environment ([`hermeticity.md`](./hermeticity.md)).
- Custom rule definitions: the schema fixes the built-in rule kinds.

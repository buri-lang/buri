## What it does

```text
buri init
buri init hello-buri
```

Creates a working repository in the current or specified directory, creating the directory if needed. The scaffold builds, tests, lints, and formats cleanly out of the box:

```text
wrote REPO.buri
wrote .gitignore
wrote libs/greeting/BUILD.buri
wrote libs/greeting/lib.buri
wrote libs/greeting/greeting.buri
wrote libs/greeting/test/greeting.buri
wrote apps/hello/BUILD.buri
wrote apps/hello/main.buri
wrote .agents/skills/buri-language/SKILL.md
```

`REPO.buri` enables `check_during_build` and `fail_on_finding` under `lint`; delete that block to opt out ([`repo-config.md`](../build/repo-config.md#lint)). See [`schema/repo.proto`](../schema/repo.proto) for all `REPO.buri` fields.

## Overwrite protection

`buri init` exits `2` without writing anything if a `REPO.buri` exists in or above the target directory, or if any target file already exists:

```text
error: `./apps/hello/main.buri` already exists; `buri init` never writes over a file
```

## Existing `.gitignore`

If `.gitignore` already exists, `buri init` appends only missing entries while keeping your existing lines and comments intact:

```text
wrote REPO.buri
updated .gitignore
```

If `.gitignore` already ignores every build output, `buri init` leaves it untouched and prints `kept .gitignore`. `.agents/skills/buri-*` follows `buri add skills` rules.

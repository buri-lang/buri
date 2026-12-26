## What it does

`buri add` installs toolchain-managed files into an existing repository. Running `buri add` with no subcommand lists available subcommands and exits `2`.

## `buri add skills`

```text
buri add skills
buri add skills ~/src/some-other-repository
```

Installs the five shipped agent skills (language, types, build system, testing, and CLI) into `.agents/skills/<name>/SKILL.md` in the current or specified directory. Works outside a repository.

### Upgrading skills

```text
wrote .agents/skills/buri-language/SKILL.md
overwrote .agents/skills/buri-types/SKILL.md
removed .agents/skills/buri-retired
```

Re-run `buri add skills` after upgrading `buri`. Every run overwrites all `buri-*` directories and removes retired ones while leaving other directories untouched.

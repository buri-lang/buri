# Installing

There is no release yet, so every path below builds from source. The Nix and
Homebrew packages build with the optimizing LLVM backend, so `buri build
--release` works the moment they finish. The Cargo path needs one flag and LLVM
21 to match them; without it you still get a working toolchain, just one that
refuses `--release` for a native platform.

**Nix.** This repository is a flake, and its default package is `buri`:

```sh
nix run github:buri-lang/buri -- version   # run it once, install nothing
nix profile install github:buri-lang/buri  # keep it
```

**Homebrew.** This repository is also its own tap:

```sh
brew tap buri-lang/buri https://github.com/buri-lang/buri.git
brew install --HEAD buri-lang/buri/buri
```

`--HEAD` builds the `main` branch. You need it until a release is tagged.

**Cargo**, with a Rust toolchain and LLVM 21 in hand:

```sh
LLVM_SYS_211_PREFIX="$HOMEBREW_PREFIX/opt/llvm@21" \
  cargo install --locked --features backend-llvm --path cli
```

The `backend-llvm` cargo feature is the optimizing native backend that `buri
build --release` needs; `LLVM_SYS_211_PREFIX` points cargo at an LLVM 21 install
(the command above reads it from Homebrew's `llvm@21`, and elsewhere it is
wherever `llvm-config-21` reports). On a host without LLVM, leave the feature
and the variable out: the toolchain still builds and does everything but a
native `--release`.

The binary has no runtime dependencies. Linking a native binary, a generator's
tool included, uses the system C toolchain: `cc`, or whatever `CC` names. The
release archives also ship lld in `libexec/buri/`, which `cc` links with; keep
it beside `bin/` when you move `buri`. Where it can't run, `buri` prints a
warning and links with the system linker. On macOS arm64, `buri` writes dev
builds itself; set `BURI_LINKER=lld` to link them with lld instead. The
JavaScript path looks for `bun` or `node` on your `PATH`, or the one `BURI_JS`
names.

## Setting up a repository

Your first repository is one command:

```sh
buri init hello-buri && cd hello-buri && buri test //...
buri init                                # into the working directory instead
```

`buri init` writes a repository that builds, tests, lints and formats clean the
moment it lands:

| What lands | What it is |
|---|---|
| `REPO.buri` | The repository root, with linting on from the first commit |
| `libs/greeting/` | A library, in the two files a library needs: `lib.buri` and one module behind it |
| `libs/greeting/test/` | Its test suite, importing the library by label the way a dependent does |
| `apps/hello/` | A binary that depends on the library, with `main` and its context |
| `.gitignore` | What the build writes |
| `.agents/skills/` | The agent skills, one directory per skill |

Run `init` rather than copying files out of a page: those skills are the
release's own account of the toolchain, and each is a page here too, starting
with [the language skill](../reference/skills/buri-language.md).

`buri init` never writes over your work. A `REPO.buri` at the target, or above
it, stops the command — a repository inside another one is not a root. So does
any other file it was about to write.

Your `.gitignore` is the one exception, since `git init` first is the ordinary
way to start:

```text
updated .gitignore   your lines kept, the build's entries appended below them
kept .gitignore      it already ignored everything the build writes
```

## Skills in a repository you already have

```sh
buri add skills                            # here
buri add skills ~/src/some-other-repository
```

`buri add skills` writes the same skills into `.agents/skills/` and touches
nothing else. The skills are compiled into the binary, so it works in any
directory, Buri repository or not.

Run it again to upgrade. A skill directory whose name begins `buri-` belongs to
the toolchain, so every run rewrites it and removes any the release has stopped
shipping. A directory named anything else is yours, and `buri add skills` never
reads, writes, or removes it.

## Next

[Your first program](./first-program.md) comes next.

# Installing

Install `buri` from source using Nix, Homebrew, or Cargo.

### Nix

```sh
nix run github:buri-lang/buri -- version   # run once without installing
nix profile install github:buri-lang/buri  # install to your profile
```

### Homebrew

```sh
brew tap buri-lang/buri https://github.com/buri-lang/buri.git
brew install --HEAD buri-lang/buri/buri
```

### Cargo

```sh
LLVM_SYS_211_PREFIX="$HOMEBREW_PREFIX/opt/llvm@21" \
  cargo install --locked --features backend-llvm --path cli
```

Nix and Homebrew build with the optimizing LLVM backend, so `buri build --release` works immediately. For Cargo, passing the `backend-llvm` feature and setting `LLVM_SYS_211_PREFIX` (to your LLVM 21 prefix from `llvm-config-21`) enables native `--release` builds. Without LLVM, drop the flag and environment variable to get a working toolchain for dev and JS builds.

### Runtime and linker requirements

- Native linking uses `cc` (or `CC`). Release archives bundle `lld` in `libexec/buri/`; keep it next to `bin/` when moving `buri`, or `buri` falls back to the system linker with a warning.
- On macOS arm64, `buri` writes dev builds directly. Set `BURI_LINKER=lld` to link dev builds with `lld` instead.
- JavaScript targets run with `bun` or `node` on `PATH`, or the runtime set in `BURI_JS`.

## Setting up a repository

```sh
buri init hello-buri && cd hello-buri && buri test //...
buri init                                # initialize the current directory
```

`buri init` scaffolds a repository that builds, tests, formats, and lints cleanly:

- `REPO.buri` and `.gitignore` at the repository root.
- A sample library in `libs/greeting/` with tests and a binary in `apps/hello/` (see [Your first program](./first-program.md)).
- Agent skills in `.agents/skills/` (starting with [the language skill](../reference/skills/buri-language.md)).

`buri init` refuses to overwrite existing files or initialize inside another repository with a `REPO.buri`. It only updates an existing `.gitignore`, preserving your lines and appending build entries if missing.

## Skills in an existing repository

```sh
buri add skills                            # current directory
buri add skills ~/src/some-other-repository
```

`buri add skills` writes the toolchain's embedded skills into `.agents/skills/` in any directory, even outside a Buri repository. Run it again to upgrade: it refreshes `buri-*` directories, removes deprecated ones, and leaves your own skill directories untouched.

## Next

Continue with [Your first program](./first-program.md).

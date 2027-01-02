{
  description = "compiler toolchain";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    flake-utils.url = "github:numtide/flake-utils";

    # THE THIRD INPUT, AND WHAT IT BUYS: A LINUX PACKAGE THAT CAN LINK.
    #
    # This flake had two inputs on purpose, and an input is a real cost — a
    # second source of a compiler, a second lockfile entry, a second thing to
    # bump. What buys this one is not convenience: it is the difference
    # between a `buri` that produces Linux executables and one that refuses
    # to.
    #
    # `pkgs.rustPlatform`'s rustc ships `rust-std` for the host triple alone,
    # and there is no `rustup` in a sandbox to add another with. On Linux
    # `cli/build.rs` needs `<arch>-unknown-linux-musl`'s std — it probes
    # `rustc --print target-libdir --target <musl>` for the `self-contained/`
    # directory it bakes eleven files out of — so without it the derivation
    # took `build.rs`'s documented degradation and built a **glibc** archive
    # with an empty sysroot. The toolchain that came out then refused every
    # native Linux link in the product's own words
    # (`build/link.rs::libc_for`): loud, correct, and a compiler with its
    # native backend switched off by the way it was packaged.
    #
    # `rust-bin.fromRustupToolchain`, with the musl targets added, is
    # upstream's own dist tarball, which is exactly where the
    # `self-contained/` directory comes from — measured, not assumed: the
    # override's sysroot holds precisely the eleven files `cli/src/build/musl.rs`
    # bakes, and `--print target-libdir --target <musl>` resolves into it.
    # `pkgs.pkgsCross.musl64` was the other candidate and answers a different
    # question — it cross-compiles the *toolchain* to musl, where what is
    # wanted is a toolchain that can produce musl artifacts — and a nixpkgs
    # std built against its own musl carries no `self-contained/` at all.
    #
    # `follows`, so that the overlay's nixpkgs is this flake's nixpkgs: one
    # copy of nixpkgs in the lockfile, and a `pkgs` whose rust and whose
    # everything-else come from the same tree.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { self, nixpkgs, flake-utils, rust-overlay }:
    # The four systems a `buri` binary is expected on: aarch64 and x86_64,
    # Darwin and Linux.
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        # The overlay is what puts `pkgs.rust-bin` there; nothing else in this
        # `pkgs` changes, so every other package is still the one `nixos-25.11`
        # names.
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        inherit (pkgs) lib;

        # The bun CI's `oven-sh/setup-bun` installs, read from the same
        # `.bun-version`, so `nix develop` and CI run the suite on one engine
        # and one Unicode version; nixpkgs' own bun lags behind it. The
        # hashes are that release's `SHASUMS256.txt`, so a new version needs
        # new ones.
        bunVersion = lib.trim (builtins.readFile ./.bun-version);
        bunAsset =
          {
            aarch64-darwin = {
              name = "darwin-aarch64";
              sha256 = "c240d7f0ccb90c263a849fcdb09b7ee62630d921348ed6aafda86b9d577bc510";
            };
            x86_64-darwin = {
              name = "darwin-x64";
              sha256 = "50a3491f73abc2fe81673171a85762d3bc2cc1680ccecadd983de99adf77977e";
            };
            aarch64-linux = {
              name = "linux-aarch64";
              sha256 = "baa6bb36f51d6e58561e02bbea825038a9df454f673d6d776e8bbf86f8c7850e";
            };
            x86_64-linux = {
              name = "linux-x64";
              sha256 = "bf8ccbfb2b0b80159e0f9a6d15c55317add8077534dbc6130a3edb52fccb395c";
            };
          }
          .${system};
        # The node CI's `actions/setup-node` installs, read from the same
        # `.node-version`: node 22 and 24 round some floats differently. A
        # nixpkgs update that moves node fails here until that file follows.
        nodeVersion = lib.trim (builtins.readFile ./.node-version);
        node =
          let
            pinned = pkgs."nodejs-slim_${lib.versions.major nodeVersion}";
          in
          assert lib.assertMsg (pinned.version == nodeVersion)
            "nixpkgs has node ${pinned.version}, but .node-version names ${nodeVersion}";
          pinned;
        bun = pkgs.bun.overrideAttrs {
          version = bunVersion;
          src = pkgs.fetchurl {
            name = "bun-${bunAsset.name}.zip";
            url = "https://github.com/oven-sh/bun/releases/download/bun-v${bunVersion}/bun-${bunAsset.name}.zip";
            inherit (bunAsset) sha256;
          };
          sourceRoot = "bun-${bunAsset.name}";
          # On macOS bun maps case, normalizes and segments with the system's
          # ICU, and nixpkgs relinks it against its own, which is two Unicode
          # versions older than macOS 26's (ICU 78, Unicode 17.0). The release
          # as published runs on the system's, as `setup-bun`'s does, so it is
          # left unpatched; it is already signed, and nothing reads the shell
          # completions the original hook writes.
          postPhases = [ ];
        };

        # The triple the Linux half of this package is *about*.
        #
        # A substring replacement over the host's own config triple, which is
        # the same transformation `cli/build.rs::product_target` makes and is
        # deliberately the same shape: an `arm-unknown-linux-gnueabihf` host
        # becomes `...-musleabihf`, where a triple rebuilt from the
        # architecture would have dropped the ABI suffix and named a target
        # that does not exist. On Darwin the replacement finds nothing, the
        # value is the host triple, and nothing below reads it.
        muslTarget =
          builtins.replaceStrings [ "-linux-gnu" ] [ "-linux-musl" ]
            pkgs.stdenv.hostPlatform.config;
        # `cc-rs` spells its per-target variables with underscores:
        # `CC_aarch64_unknown_linux_musl`. Same string, one substitution.
        muslKey = builtins.replaceStrings [ "-" ] [ "_" ] muslTarget;
        # A `cc` that is musl's own gcc, as Alpine's is, for
        # `cli/tests/native/link.rs` to link through on Linux. musl's wrapper
        # runs the unwrapped gcc, as Debian's runs the system's: through the
        # stdenv's wrapper the link took glibc's `libc.so` instead of musl's.
        muslGcc = pkgs.writeShellScriptBin "musl-gcc" ''
          REALGCC=${pkgs.gcc.cc}/bin/gcc exec ${pkgs.musl.dev}/bin/musl-gcc "$@"
        '';

        # The compiler this package and the dev shell are built by, on every
        # system: the one `rust-toolchain.toml` pins, which is also the one CI
        # installs. The flake adds both musl targets, which the toml leaves to
        # each CI job: the Linux build needs its own, and macOS cross-builds
        # x86_64 Linux output.
        #
        # `makeRustPlatform`, because `buildRustPackage` takes its `rustc` and
        # `cargo` from a platform rather than from the arguments, and a
        # toolchain wired anywhere else is a toolchain the build does not use.
        rustToolchain = pkgs.rust-bin.fromRustupToolchain (
          (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain
          // {
            targets = [
              "x86_64-unknown-linux-musl"
              "aarch64-unknown-linux-musl"
            ];
          }
        );
        # The coverage gate's compiler. Branch coverage is unstable, so it
        # needs a nightly; nothing else builds with this one. The last 1.99
        # nightly, the closest one to `rust-toolchain.toml`'s release.
        coverageToolchain = pkgs.rust-bin.nightly."2026-08-15".minimal.override {
          # `rust-src` for the runtime archive's `std`, as in `rust-toolchain.toml`.
          extensions = [
            "llvm-tools-preview"
            "rust-src"
          ];
          targets = [
            "x86_64-unknown-linux-musl"
            "aarch64-unknown-linux-musl"
          ];
        };
        rustPlatform = pkgs.makeRustPlatform {
          cargo = rustToolchain;
          rustc = rustToolchain;
        };

        # nextest 0.9.145 or later, which `nixos-25.11` doesn't have yet (it
        # ships 0.9.114). Older ones make each test's capture pipe in two calls
        # on macOS, so a test started between them inherits a sibling's pipe and
        # nextest reports the sibling as leaky.
        # `.config/nextest.toml` refuses an older one.
        #
        # nextest's own release binary, not a build from source: built here it
        # was the slowest step of every CI coverage job, eight minutes of the
        # macOS shard and four of a Linux one, because no binary cache has it.
        # The Linux tarballs hold a static musl executable and the macOS one a
        # universal Mach-O, so there is nothing to patch.
        cargoNextest =
          let
            version = "0.9.146";
            target =
              {
                x86_64-linux = "x86_64-unknown-linux-musl";
                aarch64-linux = "aarch64-unknown-linux-musl";
                aarch64-darwin = "universal-apple-darwin";
                x86_64-darwin = "universal-apple-darwin";
              }
              .${system};
          in
          pkgs.stdenvNoCC.mkDerivation {
            pname = "cargo-nextest";
            inherit version;
            src = pkgs.fetchurl {
              url = "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${version}/cargo-nextest-${version}-${target}.tar.gz";
              sha256 =
                {
                  x86_64-unknown-linux-musl = "b64617e8640624e8f9ba99819e37d7971154e97836d7ae4774fed4715501a6aa";
                  aarch64-unknown-linux-musl = "62ae8b4ad034704f67417f8ed8b897566d82359ab44952729b925fb37eeb7622";
                  universal-apple-darwin = "39785160b3c2f6ed9a765049cf4fa79f3b39aa02eb7598a5a0e2a1a0b9ffb9a8";
                }
                .${target};
            };
            # The tarball is a single `cargo-nextest` at top level.
            sourceRoot = ".";
            dontConfigure = true;
            dontBuild = true;
            dontStrip = true;
            dontPatchELF = true;
            installPhase = ''
              install -Dm755 cargo-nextest "$out/bin/cargo-nextest"
            '';
            meta.mainProgram = "cargo-nextest";
          };

        # The package version is `0.0.0-dev`, which a from-source `buri version`
        # prints too. Releases get theirs from `BURI_VERSION` in the nightly.
        cargoToml = builtins.fromTOML (builtins.readFile ./cli/Cargo.toml);

        # LLVM 21.1, pinned deliberately rather than taken from the default
        # `llvmPackages`. The flake's
        # `nixos-25.11` provides 12 through 21 (21.1.7 is the default) and no
        # 22 -- so pinning 22, which is the newest inkwell supports, would mean
        # bumping this flake's nixpkgs in service of a codegen decision.
        #
        # `.dev`, not the default output: `.dev` carries `bin/llvm-config` and
        # the headers, which is what `llvm-sys`'s build script looks for, and
        # pointing at the default output fails in a way whose error message
        # does not say so.
        llvm = pkgs.llvmPackages_21.llvm;

        # The linker the shells put on `PATH`: `ld64.lld` on macOS and
        # `ld.lld` on Linux. It follows the default `llvmPackages` rather than
        # the pinned 21, which is fine: a linker's version need not match the
        # compiler's.
        #
        # Beside it, its resident form (`cli/linker/resident.cpp`,
        # `cli/src/build/resident.rs`), built from the same lld libraries, as
        # the release archives ship it. `ld64.lld` spends about 146M
        # instructions starting, loading `libLLVM.dylib`; the resident one
        # starts once a build and forks for each link.
        lld =
          let
            linker = if pkgs.stdenv.isDarwin then "ld64.lld" else "ld.lld";
            flavour = if pkgs.stdenv.isDarwin then "MachO" else "ELF";
            # lldELF compresses sections with zlib and zstd itself.
            compression = if pkgs.stdenv.isDarwin then "" else "-lz -lzstd";
          in
          pkgs.stdenv.mkDerivation {
            pname = "lld-with-resident";
            inherit (pkgs.lld) version;
            src = ./cli/linker;
            buildInputs = pkgs.lib.optionals (!pkgs.stdenv.isDarwin) [
              pkgs.zlib
              pkgs.zstd
            ];
            dontConfigure = true;
            buildPhase = ''
              $CXX -std=c++17 -O2 -Wall -Werror \
                -I${pkgs.lld.dev}/include -I${pkgs.llvmPackages.libllvm.dev}/include \
                resident.cpp \
                ${pkgs.lld.lib}/lib/liblld${flavour}.a ${pkgs.lld.lib}/lib/liblldCommon.a \
                -L${pkgs.llvmPackages.libllvm.lib}/lib -lLLVM ${compression} \
                -o ${linker}-resident
            '';
            installPhase = ''
              mkdir -p $out/bin
              ln -s ${pkgs.lld}/bin/* $out/bin/
              install -m755 ${linker}-resident $out/bin/
            '';
            # It has to start and answer: a library its loader can't find
            # fails here rather than as links that quietly fall back to
            # the linker.
            doInstallCheck = true;
            installCheckPhase = ''
              printf '2\0/\0--version\0' | $out/bin/${linker}-resident | head -c 1 | od -An -tu1 | grep -qx ' *0'
            '';
          };

        # ---------------------------------------------------------------------
        # Two lockfiles, one vendor directory.
        # ---------------------------------------------------------------------
        #
        # This repository has **two** cargo dependency trees and a sandboxed
        # build has to carry both. The toolchain's is `./Cargo.lock`. The
        # runtime's is `cli/runtime/manifest.lock` — `cli/runtime` is a package
        # of its own, four crates behind `net`, and `cli/build.rs` runs a
        # *nested* `cargo` to build it into `libburi_rt.a`, the archive every
        # native binary this compiler produces is linked against.
        #
        # `rustPlatform.importCargoLock` takes one `lockFile`, so vendoring the
        # toolchain's alone left that nested cargo with no source for the
        # runtime's tree: it took the degradation path `cli/build.rs`'s header
        # argues for — an empty archive, a `cargo:warning`,
        # `runtime_native::AVAILABLE == false` — and `nix build` produced a
        # green toolchain *less capable* than the one `cargo install buri`
        # produces. A packaging path that silently drops the native backend is
        # not a packaging detail; it is a different compiler under the same
        # version number, and it is what this merge closes.
        #
        # **The merge is of the directories, not of the lockfiles**, and that is
        # a decision rather than a convenience. Cargo's vendored `directory`
        # source is a flat set of `name-version` directories, so two vendor
        # directories become one by linking both sets into a third and writing
        # the source-replacement config once. Merging the lockfiles instead
        # fails on nixpkgs' own hook: `cargoSetupPostPatchHook` diffs the vendor
        # directory's `Cargo.lock` against the one in `src` and aborts the build
        # when they differ, so a merged lockfile would have to be un-merged
        # again before the build could start. Here `Cargo.lock` stays the
        # toolchain's, byte for byte.
        #
        # Neither `importCargoLock` call takes a hash: both read theirs out of
        # the lockfile they are given, so there is still no `cargoHash` to keep
        # in sync by hand and a lockfile edit needs no second edit here.
        toolchainCrates = rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
        runtimeCrates = rustPlatform.importCargoLock {
          lockFile = ./cli/runtime/manifest.lock;
        };

        # **The name is load-bearing.** `cargoSetupHook` copies `$cargoDeps`
        # into the build root under its own basename with the store hash
        # stripped, and the `directory =` line below names that basename — so a
        # derivation called anything else produces a config pointing at a
        # directory that is not there.
        cargoVendorDir = pkgs.runCommand "cargo-vendor-dir" { } ''
          mkdir -p $out/.cargo

          # The toolchain's, unmerged: this is the file the hook diffs against
          # `src`'s, and the two must be identical.
          ln -s ${./Cargo.lock} $out/Cargo.lock

          cat > $out/.cargo/config.toml <<'EOF'
          [source.crates-io]
          replace-with = "vendored-sources"

          [source.vendored-sources]
          directory = "cargo-vendor-dir"
          EOF

          # Deduplicated by `name-version`, and that is exact rather than
          # hopeful: crates.io fixes the checksum for a name and a version, and
          # `importCargoLock` fetches by that checksum, so a crate in both trees
          # is the same bytes from the same store path and the second link would
          # only fail with "File exists".
          #
          # A git dependency's crate directory carries a `.cargo-config` stanza
          # that has to reach the config file above, keyed by source URL rather
          # than by crate because one repository can hold several. Neither
          # lockfile has a git dependency today; the loop carries them anyway,
          # because the alternative is a trap that springs on whoever adds the
          # first one and presents as an unresolvable tree rather than as an
          # error about vendoring.
          #
          # A third set: `std`'s own dependencies, which the runtime archive
          # builds `std` with (`StdSource` in `cli/build.rs`). `rust-src`
          # ships them already vendored, so they need no fetch of their own.
          declare -A seen
          for crate in ${toolchainCrates}/*/ ${runtimeCrates}/*/ \
            ${rustToolchain}/lib/rustlib/src/rust/library/vendor/*/; do
            crate=''${crate%/}
            name=$(basename "$crate")
            if [ -n "''${seen[crate:$name]:-}" ]; then continue; fi
            seen[crate:$name]=1
            ln -s "$crate" "$out/$name"

            if [ -e "$crate/.cargo-config" ]; then
              key=$(sed 's/\[source\."\(.*\)"\]/\1/; t; d' < "$crate/.cargo-config")
              if [ -z "''${seen[source:$key]:-}" ]; then
                seen[source:$key]=1
                cat "$crate/.cargo-config" >> $out/.cargo/config.toml
              fi
            fi
          done
        '';

        # The one owner/repo string the prebuilt path needs. `nix run
        # github:buri-lang/buri` still names the repository at the call site, so
        # nothing else in this flake has to know where it is hosted — but a
        # release download is a URL, and this is where it is spelled.
        repo = "https://github.com/buri-lang/buri";

        # ---------------------------------------------------------------------
        # The nightly prebuilt install (packages.default).
        # ---------------------------------------------------------------------
        #
        # `packages.default` installs the prebuilt `buri` from the `v<version>`
        # GitHub release rather than compiling from source. The block below is
        # the ONLY thing `.github/workflows/nightly.yml` rewrites each night —
        # the version and one sha256 per release target — and every field it
        # touches carries a `# nightly:...` marker so that rewrite is a
        # deterministic `sed`. The values shipped here are syntactically valid
        # PLACEHOLDERS: the flake evaluates with them (`nix flake show`), and
        # only a `nix build` of `packages.default` fetches the tarball and
        # checks the hash — which cannot succeed until the first real release
        # exists. The from-source escape hatch (`packages.from-source`) is what
        # builds today.
        nightly = {
          version = "0.3.107"; # nightly:version
          hashes = {
            "aarch64-apple-darwin" = "ea46ef068d6ff1a40db4dfd0fcbc0f296645ecd47acf7143e57621ab9e8f5143"; # nightly:hash:aarch64-apple-darwin
            "x86_64-unknown-linux-musl" = "3c88dd73a0d158ae63a7cc2e4572aa777af091a0099c177f092f96e40d448eca"; # nightly:hash:x86_64-unknown-linux-musl
            "aarch64-unknown-linux-musl" = "5a64d5d2adc6872ff55528507f7f1a40608bd87220e0c1ebe2cbbd92a5dfde4d"; # nightly:hash:aarch64-unknown-linux-musl
          };
        };

        # The release target triple for each nix system, or `null` where there
        # is no nightly build — `x86_64-darwin`, because the three decided
        # targets do not include an Intel mac. A `null` system falls back to the
        # from-source build below, so `nix build` still works there.
        nightlyTarget =
          {
            aarch64-darwin = "aarch64-apple-darwin";
            x86_64-linux = "x86_64-unknown-linux-musl";
            aarch64-linux = "aarch64-unknown-linux-musl";
          }
          .${system} or null;

        # Fetch the release tarball, unpack it, install `buri` into `$out/bin`.
        # On Linux the binary is a static-PIE musl executable, so there is no
        # interpreter to patch — `stdenvNoCC` runs no autoPatchelf and this
        # derivation disables the ELF fixups explicitly; on macOS it is the
        # native arm64 Mach-O linked against the system `libSystem`. No
        # compiler, no LLVM, no cargo: the prebuilt path exists so an install
        # costs a download rather than a twenty-minute LLVM build.
        prebuilt = pkgs.stdenvNoCC.mkDerivation {
          pname = cargoToml.package.name;
          version = nightly.version;
          src = pkgs.fetchurl {
            url = "${repo}/releases/download/v${nightly.version}/buri-${nightly.version}-${toString nightlyTarget}.tar.gz";
            sha256 = nightly.hashes.${toString nightlyTarget};
          };
          # The tarball holds bin/buri and libexec/buri, the lld buri links with,
          # at top level; older ones hold a single `buri`.
          sourceRoot = ".";
          dontConfigure = true;
          dontBuild = true;
          # A prebuilt release binary ships as-is: no strip, no RPATH rewriting.
          dontStrip = true;
          dontPatchELF = true;
          installPhase = ''
            runHook preInstall
            if [ -e bin/buri ]; then
              mkdir -p "$out"
              cp -R bin libexec "$out/"
            else
              install -Dm755 buri "$out/bin/buri"
            fi
            runHook postInstall
          '';
          meta = {
            inherit (cargoToml.package) description;
            mainProgram = "buri";
            license = pkgs.lib.licenses.mit;
            platforms = pkgs.lib.platforms.unix;
          };
        };

        # Lean for `formal/`, from a nixpkgs-unstable release: nixos-25.11 has
        # 4.25. cache.nixos.org serves it, so CI's `lean` job needs no GitHub
        # download (elan's timed out in run 50431521562). That nixpkgs has
        # dropped x86_64-darwin, so there is no Lean there.
        lean =
          if system == "x86_64-darwin" then
            null
          else
            (import (builtins.fetchTarball {
              url = "https://releases.nixos.org/nixpkgs/nixpkgs-27.05pre1144026.1e69be93f906/nixexprs.tar.xz";
              sha256 = "0zm19p40ay9l93diqvkpsr6b5bdsr5nlhy21si21zgfyzcp0d9jf";
            }) { inherit system; }).lean4;
      in
      {
        # The from-source build, kept as an escape hatch and unchanged from when
        # it was `packages.default`: `nix build .#from-source` compiles `buri`
        # with the LLVM backend the way it always did. `packages.default` (below)
        # is the prebuilt install; on `x86_64-darwin`, which has no nightly
        # target, `default` falls back to this.
        packages.from-source = rustPlatform.buildRustPackage ({
          pname = cargoToml.package.name;
          inherit (cargoToml.package) version;
          # The flake's own source. In a checkout that is a git repository this
          # is the tracked tree, so a `nix build` that fails on a file `cargo
          # build` finds is a file that has not been `git add`ed yet.
          src = self;

          # The dependencies of both trees are held to the bar stated in the
          # root `Cargo.toml`: a code generator or a platform interface, behind
          # a cargo feature the default build can turn off, whose absence
          # degrades rather than breaks. One crate has cleared it on the
          # toolchain's side -- `inkwell` behind `backend-llvm` -- and four on
          # the runtime's, behind `net`; the lockfiles name their closures and
          # `cargoVendorDir` above fetches both.
          #
          # `cargoDeps`, not `cargoLock`. `cargoLock` is sugar for one
          # `importCargoLock` over one lockfile, which is the one thing this
          # package cannot use: the nested cargo in `cli/build.rs` needs the
          # runtime's tree in the same vendor directory. Nothing else about the
          # vendoring changes -- no `cargoHash`, and the sources are still
          # fetched by the checksums in the lockfiles.
          cargoDeps = cargoVendorDir;

          # Built **with** `backend-llvm`, because a `nix build` produces the
          # release toolchain and a release toolchain must be able to produce
          # release artifacts: a `buri build --release` off this package must
          # link a native binary rather than refuse for want of the optimizing
          # backend. The default features are `backend-stencil` alone, so the
          # flip is `buildNoDefaultFeatures = false` kept beside the three lines
          # that turn the optional backend on -- `buildFeatures = [
          # "backend-llvm" ]`, the pinned `llvm.dev` in `nativeBuildInputs`, and
          # `LLVM_SYS_211_PREFIX` pointing at it.
          #
          # This flip was deliberately deferred until it could be a real test
          # rather than a claim: `src = self` is the *tracked* tree, so a
          # `nix build` run beside an uncommitted backend builds the previous
          # one and proves nothing about the new. That condition is now met --
          # the LLVM backend is committed and CI's advisory `release` job is
          # green -- so the flip lands here, where `nix build` exercises the
          # backend it ships. The vendoring needs nothing extra: `./Cargo.lock`
          # names `inkwell`'s closure and `cargoVendorDir` fetches it whether or
          # not the feature is on.
          buildNoDefaultFeatures = false;
          buildFeatures = [ "backend-llvm" ];

          # `llvm-sys`'s build script wants the headers and `bin/llvm-config`
          # that live in `llvm.dev`, and it refuses to guess -- hence the pin
          # made available here and named by `LLVM_SYS_211_PREFIX` below. The
          # pin is LLVM 21.1 (`llvmPackages_21`), the same
          # one the devShell uses; a version mismatch is a build failure rather
          # than a silent substitution.
          nativeBuildInputs = [ llvm.dev ];

          # What `llvm-config --system-libs` asks the final `buri` link to
          # carry beside LLVM's own libraries: `libffi` is the one the macOS
          # build cannot link without (`ld: library not found for -lffi`), and
          # `libxml2`/`zlib` are the rest of the set most LLVM configurations
          # name. `zstd` and `ncurses` are carried too: this derivation's LLVM
          # link is only exercised in CI on the Linux `nix` leg, whose LLVM 21
          # `--system-libs` names them where macOS does not, and an unused input
          # costs nothing. This is the superset of what either host asks for.
          buildInputs = [ pkgs.libffi pkgs.libxml2 pkgs.zlib pkgs.zstd pkgs.ncurses ];

          # `llvm-sys` refuses to guess where LLVM is; without this the
          # `backend-llvm` build fails at its build script rather than at a
          # link. `.dev`, not the default output, because that is where
          # `bin/llvm-config` and the headers are.
          LLVM_SYS_211_PREFIX = "${llvm.dev}";

          # The archive is real, and this build fails if it is not.
          #
          # The same liveness gate `cli/tests/ci.rs::the_runtime_archive_is_real`
          # is, reduced here to the two halves this sandbox can ask: the archive
          # is not empty, and on Linux it is a musl archive. The suite's copy is
          # the fuller one — size budget, symbol table, the entropy door — and it
          # cannot run here, because this derivation builds the toolchain and
          # does not run its tests. The reason a copy exists at all is that the
          # failure it catches is exactly the one this flake had: `cli/build.rs`
          # degrades to an empty archive rather than breaking, so a vendoring
          # mistake produces a green `nix build` and a toolchain with no native
          # backend, which is invisible until a user's `buri build` refuses.
          #
          # An assertion and not a degradation, because on **these** hosts there
          # is nothing to degrade to: `flake-utils.lib.eachDefaultSystem` builds
          # for aarch64/x86_64 × Darwin/Linux, and `cli/build.rs`'s `supported`
          # is `-apple-darwin` or `-linux-`, so every system this derivation is
          # ever instantiated for is one the runtime builds on. The genuinely
          # unsupported host still gets its empty archive; it just does not get
          # it from here.
          postBuild = ''
            archive=$(find target -path '*/out/libburi_rt.a' -size +0 | head -1)
            if [ -z "$archive" ]; then
              echo "libburi_rt.a is empty or absent: this toolchain has no native backend" >&2
              exit 1
            fi
            if [ "$(uname -s)" = Linux ] && ! grep -qx musl "$archive.libc"; then
              echo "libburi_rt.a was built against $(cat "$archive.libc"), not musl" >&2
              exit 1
            fi
            echo "libburi_rt.a: $(wc -c < "$archive") bytes"
          '';

          # WHICH LIBC THE ARCHIVE IS BUILT AGAINST, AND WHY NOTHING HERE
          # RELAXES THE ANSWER ANY MORE.
          #
          # On a Linux host `cli/build.rs` builds the runtime archive for
          # `<arch>-unknown-linux-musl`, so that every artifact `buri build`
          # links is a static-PIE musl executable that runs on any Linux. It
          # finds the bytes for that by asking `rustc --print target-libdir
          # --target <musl>` for a `self-contained/` directory, and that
          # directory exists only where the musl `rust-std` is installed beside
          # the compiler. `rustToolchain` above is that compiler: the
          # musl `targets` it adds are what put the directory
          # there, and the `postBuild` assertion above is what says so.
          #
          # This block used to set `BURI_ARCHIVE_LIBC_MAY_BE_GLIBC=1`, the one
          # escape hatch the runtime-archive assertion had, because
          # `pkgs.rustPlatform`'s rustc ships std for the host triple alone and
          # a sandbox has no `rustup` to add a target with. The archive was a
          # `gnu` archive, the baked sysroot was empty, and the toolchain that
          # came out refused every native Linux link. Nothing sets that variable
          # now — nothing has it any more — and the libc assertion is
          # load-bearing on `x86_64-linux` and `aarch64-linux` again: a
          # `nix build` that produced a glibc archive would go red.
          #
          # `BURI_MUSL=off` is deliberately NOT set. It is read by the produced
          # binary at link time rather than by this build, so setting it here
          # does nothing — and setting it *for the produced binary*, by
          # wrapping it, would trade a hermetic executable for a `buri build`
          # that silently links against the user's glibc. That is the precise
          # outcome this whole arrangement exists to prevent, and a package
          # manager is the last place to make it the default.

          # `cargo test` compiles and *runs* the examples under `crates/docs/src/docs/`,
          # which means spawning a JavaScript runtime -- a package
          # build must not depend on that, so the suite stays in `nix develop`.
          doCheck = false;

          # No runtime dependency on a JavaScript runtime: `bun` is a
          # development tool, not something an install should carry. `buri test`
          # compiles a suite to a native binary and needs only `cc` to link it;
          # where it falls back, and for `buri run` on a binary that declares no
          # output, a runtime is resolved from the user's own `PATH` (or
          # `BURI_JS`) when it is used -- cli/src/build/spawn.rs.

          meta = {
            inherit (cargoToml.package) description;
            # No `homepage`. `nix run github:buri-lang/buri` names the
            # repository at the call site, so a flake never has to know where
            # it is hosted -- and the two places that do, `Formula/buri.rb` and
            # `cli/Cargo.toml`, are then the only places a move has to be
            # reflected.
            mainProgram = "buri";
            # The repository's own `LICENSE`, as nixpkgs spells it.
            license = pkgs.lib.licenses.mit;
            platforms = pkgs.lib.platforms.unix;
          };
        }
        # RING'S C, AND THE ONE COMPILER IN THIS SANDBOX THAT CAN AIM AT MUSL.
        #
        # The rust half above is not the whole answer. The runtime's `ring` —
        # `rustls`'s crypto provider, and the reason `https://` works — builds
        # C and assembly through `cc-rs`, and a musl *rust* target makes that a
        # musl *C* compile too. `cc-rs` left to itself goes looking for
        # `musl-gcc` by name, finds none, and the build ends at a header it
        # cannot open; `cli/build.rs::musl_cc_env`'s own fallback is Debian's
        # `/usr/include/<arch>-linux-musl` over a `cc` that takes `--target=`,
        # and a nix sandbox has neither — its `cc` is gcc, which rejects the
        # flag outright. So the answer is named here, where the store paths are
        # known, rather than probed there.
        #
        # `CC_<target>`/`CFLAGS_<target>` is the pair `cc-rs` consults *first*,
        # ahead of every guess it would otherwise make, and `musl_cc_env`
        # returns untouched when it finds `CC_<target>` already set — that
        # deference is the contract this relies on, and the comment on that
        # function is its other half. The two must stay spelled the same way:
        # `muslKey` is the underscored triple `cc-rs` looks for.
        #
        # `pkgs.clang` and not the stdenv's `cc`, because one clang binary
        # compiles for every target it was built with and gcc compiles for one.
        # The `-isystem` is musl's own headers out of the store, which is the
        # nix-shaped answer to the Debian path above: hermetic, versioned with
        # the rest of `pkgs`, and no `/usr` anywhere in it. It precedes the
        # wrapper's own libc `-isystem` — cc-wrapper appends `NIX_CFLAGS_COMPILE`
        # *after* the caller's arguments — so musl's `stdlib.h` is the one
        # found, not glibc's.
        #
        # The clang wrapper prints a warning per compile handed a `--target=`
        # other than its own. It stays: `NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING`
        # makes the wrapper put the host's `-march` ahead of the `--target=`,
        # and on arm64 clang then refuses `armv8-a` for x86-64, so the build
        # writes an empty x86-64 stencil library.
        //
          lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            "CC_${muslKey}" = "${pkgs.clang}/bin/clang";
            "CFLAGS_${muslKey}" = "--target=${muslTarget} -isystem ${pkgs.musl.dev}/include";

            # THE SAME CLANG AS `CC`, AND THE SECOND HALF OF A NATIVE BACKEND.
            #
            # `cli/build.rs` builds the stencil library with `CC` — two Linux
            # blobs, cross-compiled as `clang --target=<arch>-unknown-linux-musl
            # -nostdinc -isystem $(clang -print-resource-dir)/include`, which is
            # clang's own headers and no sysroot
            # (`backend/stencil/sources.rs::compile_flags`). gcc has no
            # `--target=` and no `-print-resource-dir`, so with the stdenv's
            # `cc` the probe in `sources.rs::can_build` fails, both blobs are
            # written empty, and `backend::select` answers "the linux backend is
            # not implemented" for every native output — measured on this
            # derivation before this line existed, with a musl runtime archive
            # sitting right beside the empty stencils.
            #
            # `preBuild` and not an attribute, because cc-wrapper's setup hook
            # exports `CC` unconditionally during `setupPhase` and would
            # overwrite one. Only `CC` moves: `CXX` stays the stdenv's, and
            # nothing in either dependency tree compiles C++ under the default
            # features.
            preBuild = ''
              export CC=${pkgs.clang}/bin/clang
            '';
          }
        );

        # The prebuilt install is what `nix build`/`nix profile install` gets by
        # default. `x86_64-darwin` has no nightly target, so `default` is the
        # from-source build there — the one system where `nix build .#default`
        # still compiles.
        packages.default =
          if nightlyTarget == null then self.packages.${system}.from-source else prebuilt;

        # `nix run github:buri-lang/buri -- version` — runs the prebuilt `buri`.
        apps.default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/buri";
          meta = { inherit (cargoToml.package) description; };
        };

        # Lean for `formal/`, the one CI checks it with.
        packages.${if lean == null then null else "lean"} = lean;

        # protobuf's conformance runner, at the release `cli/tests/proto/`
        # vendors its schemas from. nixpkgs packages protobuf's library and
        # `protoc` and not this test binary, so it is built here from the
        # release tarball. `cli/tests/proto/run.sh` runs it:
        #
        #   nix build .#conformance-runner
        #   CONFORMANCE_TEST_RUNNER=result/bin/conformance_test_runner cli/tests/proto/run.sh
        packages.conformance-runner = pkgs.stdenv.mkDerivation {
          pname = "protobuf-conformance-runner";
          version = "35.1";
          src = pkgs.fetchurl {
            url = "https://github.com/protocolbuffers/protobuf/releases/download/v35.1/protobuf-35.1.tar.gz";
            hash = "sha256-8LaDjnUiqNqWEm1IcGjJWbxiSSY2jzAkrI/QOr0KGsQ=";
          };
          nativeBuildInputs = [ pkgs.cmake pkgs.ninja pkgs.pkg-config ];
          buildInputs = [ pkgs.abseil-cpp pkgs.zlib pkgs.jsoncpp ];
          # protobuf's CMake links `jsoncpp_static` in a static build, and
          # nixpkgs' jsoncpp ships only the shared library, `jsoncpp_lib`. It is
          # linked by its store path, so the runner finds it at run time on Linux
          # too, where a library is found by RPATH rather than by install name.
          postPatch = ''
            substituteInPlace cmake/conformance.cmake \
              --replace-fail "conformance_test_runner jsoncpp_static" "conformance_test_runner jsoncpp_lib"
          '';
          cmakeFlags = [
            "-Dprotobuf_BUILD_TESTS=OFF"
            "-Dprotobuf_BUILD_CONFORMANCE=ON"
            "-Dprotobuf_ABSL_PROVIDER=package"
          ];
          ninjaFlags = [ "conformance_test_runner" ];
          installPhase = ''
            install -Dm755 conformance_test_runner $out/bin/conformance_test_runner
          '';
          # The binary has to start: a library its loader cannot find fails
          # here, inside the build, rather than as a silent test failure later.
          doInstallCheck = true;
          installCheckPhase = ''
            usage="$($out/bin/conformance_test_runner --help 2>&1 || true)"
            echo "$usage" | grep -q "Usage: conformance-test-runner"
          '';
        };

        # `mkShell`, not `mkShellNoCC`. Two things in the native branch need a
        # C toolchain and neither is optional: `llvm-sys`'s build script wants
        # a C++ compiler, and the link step drives `cc` because the C driver is
        # what knows where `crt1.o`, `libc` and `libSystem.tbd` live
        # (`cli/src/build/link.rs`).
        devShells = {
        default = pkgs.mkShell ({
          # `llvm-sys` refuses to guess. Without this the `backend-llvm` build
          # fails at its build script rather than at a link.
          LLVM_SYS_211_PREFIX = "${llvm.dev}";

          packages = [
              # cargo without rust-overlay's Darwin wrapper, ahead of the one
              # in `rustToolchain`. The wrapper exports `DYLD_LIBRARY_PATH` so
              # a sandboxed build's cargo uses Nix's curl. Every process under
              # cargo inherits it: rustc, build scripts, test binaries, and the
              # `buri`, `clang` and `ld64.lld` each test starts. With it set,
              # dyld skips its prebuilt launch closures, so each start costs
              # more: `buri version` 2 → 33 ms of CPU, `clang --version` 39 →
              # 167 ms, `rustc --version` 13 → 44 ms. A shell isn't a sandbox,
              # so this cargo uses the system's curl, as rustup's does.
              # `nix build` still uses the wrapped one.
              (pkgs.runCommand "cargo-without-dyld-library-path" { } ''
                mkdir -p $out/bin
                ln -s ${rustToolchain.availableComponents.cargo}/bin/cargo $out/bin/cargo
              '')
              # rustc, cargo and clippy at the version `rust-toolchain.toml`
              # pins, ahead of any `rustup` already on `PATH`.
              rustToolchain
              # Runs the local full suite with every test binary at once
              # rather than one after another. `.config/nextest.toml` has the
              # limits, and cli/tests/README.md the command.
              cargoNextest
              bun
              # The second JavaScript engine. The suite runs some programs
              # under node as well as bun, because V8 lacks the proper tail
              # calls JavaScriptCore has and the two disagree on some floats.
              node
              # For building protobuf's `conformance_test_runner`, which
              # `cli/tests/proto/run.sh` drives and which nixpkgs does not
              # package -- `pkgs.protobuf` is the library and `protoc`, and the
              # runner is a test binary the release does not install. These are
              # what building one from the protobuf source needs;
              # cli/tests/proto/README.md has the recipe. Development only: the
              # suite is not part of `cargo test`.
              pkgs.cmake
              pkgs.ninja
              pkgs.abseil-cpp
              pkgs.zlib
              pkgs.pkg-config
              # -- the native backends -------------------------------------
              #
              # Nothing here is needed for `backend-stencil`, which is the
              # default and depends on no crate: `cargo build` works in a
              # shell with none of it. These are for `--features backend-llvm`
              # and for the link step, and they are in the shell rather than
              # in a `nix-shell -p` incantation because a contributor who
              # cannot build both backends cannot check that they agree.
              llvm.dev
              llvm
              # `llvm-config --system-libs` asks for these on most
              # configurations. `zlib` is already above; `zstd` and `ncurses`
              # are added if a configuration turns out to want them, which
              # varies.
              pkgs.libxml2
              pkgs.libffi
              # `ld64.lld` on macOS and `ld.lld` on Linux (`lld` above).
              lld
          ]
          # mold is ELF-only -- it fails with "mold does not support macOS",
          # and the Mach-O fork was archived in November 2024 with its author
          # recommending Apple's linker.
          ++ pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.mold
            muslGcc
          ]
          # Lean for `formal/`, the one CI checks it with.
          ++ pkgs.lib.optional (lean != null) lean;
        }
        # On Linux, `cc` and `CC` are clang, as on macOS. The stdenv's are gcc,
        # which has no `--target=`: `cli/build.rs` then writes an empty stencil
        # library and runtime archive. `PATH`, because the toolchain
        # propagates gcc's wrapper ahead of every package here.
        #
        # No `NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING`: with it, the wrapper puts
        # the host's `-march` ahead of every `--target=`, and on arm64 clang
        # then refuses `armv8-a` for x86-64: no x86-64 stencils get built, and
        # a cross link is refused. The cost is the wrapper's warning per compile.
        // lib.optionalAttrs pkgs.stdenv.isLinux {
          "CC_${muslKey}" = "${pkgs.clang}/bin/clang";
          "CFLAGS_${muslKey}" = "--target=${muslTarget} -isystem ${pkgs.musl.dev}/include";
          # The wrapper's `_FORTIFY_SOURCE` calls glibc's `__vfprintf_chk`,
          # which a C object the suite links against musl can't resolve.
          hardeningDisable = [ "all" ];
          shellHook = ''
            export CC=${pkgs.clang}/bin/clang
            export PATH=${pkgs.clang}/bin:$PATH
          '';
        });
        # The coverage gate's shell (coverage/compiler/src/main.rs): the default shell's
        # tools, built by the nightly that has `-Zcoverage-options=branch`.
        coverage = pkgs.mkShell (
          {
            LLVM_SYS_211_PREFIX = "${llvm.dev}";
            packages = [
              # Unwrapped cargo first, for the reason the default shell gives.
              (pkgs.runCommand "nightly-cargo-without-dyld-library-path" { } ''
                mkdir -p $out/bin
                ln -s ${coverageToolchain.availableComponents.cargo}/bin/cargo $out/bin/cargo
              '')
              coverageToolchain
              cargoNextest
              # The default shell's `bun`, so the suite's goldens match it
              # rather than whatever older `bun` is on `PATH`.
              bun
              # And its node, which the suite also runs programs under.
              node
              llvm.dev
              llvm
              pkgs.libffi
              pkgs.libxml2
              pkgs.zlib
              pkgs.zstd
              pkgs.ncurses
              lld
            ]
            ++ lib.optionals pkgs.stdenv.isLinux [
              pkgs.clang
              pkgs.mold
            ];
          }
          # What the `perf` shell sets, for the runtime's musl C, and for the
          # same reason no `NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING`.
          // lib.optionalAttrs pkgs.stdenv.isLinux {
            "CC_${muslKey}" = "${pkgs.clang}/bin/clang";
            "CFLAGS_${muslKey}" = "--target=${muslTarget} -isystem ${pkgs.musl.dev}/include";
            # The wrapper's `_FORTIFY_SOURCE` calls glibc's `__vfprintf_chk`,
            # which a C object the suite links against musl can't resolve.
            hardeningDisable = [ "all" ];
            shellHook = ''
              export CC=${pkgs.clang}/bin/clang
            '';
          }
        );
        }
        # The instruction-count gate's shell.
        # Linux only, because cachegrind is. Everything that moves a count is
        # pinned by `flake.lock` here: rustc, LLVM, clang, glibc and valgrind.
        // lib.optionalAttrs pkgs.stdenv.isLinux {
        perf = pkgs.mkShell {
          LLVM_SYS_211_PREFIX = "${llvm.dev}";
          # What `from-source` sets, for the same reason: the runtime's musl C.
          "CC_${muslKey}" = "${pkgs.clang}/bin/clang";
          "CFLAGS_${muslKey}" = "--target=${muslTarget} -isystem ${pkgs.musl.dev}/include";
          # No `NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING`, for the default
          # shell's reason: on arm64 the build would write an empty x86-64
          # stencil library, and Memcheck, which builds in this shell, would
          # fail every cross-emission test.
          packages = [
            rustToolchain
            llvm.dev
            pkgs.libffi
            pkgs.libxml2
            pkgs.zlib
            pkgs.zstd
            pkgs.ncurses
            pkgs.clang
            lld
            pkgs.mold
            pkgs.valgrind
            muslGcc
            # `taskset`, which pins a measured process to one core.
            pkgs.util-linux
            # What runs the build-time generators of the goals' monorepo
            # workload (cli/benches/goals.rs).
            bun
          ];
          # `cli/build.rs` needs clang; the stdenv's `cc` is gcc here.
          shellHook = ''
            export CC=${pkgs.clang}/bin/clang
          '';
        };
        }
        # The runtime benchmark suite's shell (cli/benches/runtime/README.md):
        # the compilers its other-language columns were measured with. Zig and
        # Go come from the nixpkgs those measurements used, Rust from a
        # rust-overlay that has its 1.100.1, and Roc is its macOS arm64
        # nightly. Each is fetched by hash only when this shell is entered, so
        # no other shell pays for them. C is Apple clang at /usr/bin/clang,
        # which nix can't provide. Rust pulls in nix's clang wrapper, so the
        # shell hook puts the four compilers and then /usr/bin first on PATH
        # and drops the wrapper's NIX_ settings: rustc links with Apple's
        # `cc`, as in the measurements.
        // lib.optionalAttrs (system == "aarch64-darwin") {
        bench =
          let
            benchPkgs = import (builtins.fetchTarball {
              url = "https://github.com/NixOS/nixpkgs/archive/81aaf405385a4a2b475fa9983647adf5e057f87b.tar.gz";
              sha256 = "1c0x3x1b9agfhcrqvrn8n4jqskf9v0aj1x8r08lzzkam1j96d481";
            }) {
              inherit system;
              overlays = [
                (import (builtins.fetchTarball {
                  url = "https://github.com/oxalica/rust-overlay/archive/4e81a34ecf6f8bb19dd28a404b2682af0ae7f6f3.tar.gz";
                  sha256 = "1v598scfg7bisw26xz37h63v793kx6lc1298g09fc92y9p2fcrm8";
                }))
              ];
            };
            roc = benchPkgs.runCommand "roc-nightly-2026-12-08-e7b92d0" {
              src = benchPkgs.fetchzip {
                url = "https://github.com/roc-lang/nightlies/releases/download/nightly-2026-12-08-e7b92d0/roc_nightly-macos_apple_silicon-2026-12-08-e7b92d0.tar.gz";
                hash = "sha256-7G5qpSEqhxM7rNLLlHPyKhmWTaGHNt56whlXU0uwjpo=";
              };
            } ''
              mkdir -p $out/bin $out/share
              cp -R $src $out/share/roc
              ln -s $out/share/roc/roc $out/bin/roc
            '';
            tools = [
              benchPkgs.rust-bin.stable."1.100.1".minimal
              benchPkgs.zig
              benchPkgs.go
              roc
            ];
          in
          benchPkgs.mkShellNoCC {
            packages = tools;
            shellHook = ''
              export PATH="${benchPkgs.lib.makeBinPath tools}:/usr/bin:/bin:/usr/sbin:/sbin:$PATH"
              unset $(env | sed -n 's/^\(NIX_[A-Za-z0-9_]*\)=.*/\1/p') SDKROOT DEVELOPER_DIR
            '';
          };
        };
      }
    );
}

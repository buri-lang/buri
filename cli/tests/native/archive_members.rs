//! A Linux link hands mold only the members of the baked archives and the
//! host's `libgcc.a` a program can need (`design/PERFORMANCE.md` §6.146,
//! §6.149).
//!
//! mold reads every member of every archive it is handed, so a link handed the
//! whole runtime archive, `libc.a`, `libunwind.a` and `libgcc.a` paid for all
//! of them.
//! Each program here is built on every native backend, run, and its
//! `BURI_PROFILE=1` count of the members handed over is held to a bound. The
//! count is of what the linker was handed, not a timing.

use crate::hang::Capped;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Prints one line.
const HELLO: &str = r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Stdout: host.stdout };
    let _said = io.println(ctx, "hello").ignore();
    .Ok(())
}
"#;

/// Binds a server on a port of its own, says which, and stops.
const SERVES: &str = r#"from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Clock, Listen, Stdout, Tasks };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Clock: host.clock,
        Listen: host.listen,
        Stdout: host.stdout,
        Tasks: host.tasks,
    };
    let plan = server.Server {
        port: 0,
        onRequest: fn(c, request) => http.text(c, request.path()),
        drain: .None,
    };
    match (server.bind(ctx, plan)) {
        .Err(e) => .Err(server.errorText(e)),
        .Ok(listener) => {
            let _said = io.println(ctx, "bound ${listener.port > 0}").ignore();
            .Ok(())
        }
    }
}
"#;

/// The most members a program that only prints may be handed. A whole link
/// hands about 1,900; such a program needed 362 when this was written.
const HELLO_MOST: u64 = 600;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// `source` as `//cmd/app` in a repository of its own, built on `backend`
/// with `mode`, with `~/.buri` at `home` if one is given: its binary, and the
/// `BURI_PROFILE=1` counts the build printed.
fn built(
    name: &str,
    source: &str,
    backend: &str,
    mode: &[&str],
    home: Option<&Path>,
) -> (PathBuf, String) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("archive-members-{}", std::process::id()))
        .join(format!("{name}-{backend}"));
    let _ = std::fs::remove_dir_all(&root);
    write(&root, "REPO.buri", "");
    let variant = format!(
        "linux-{}",
        if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        }
    );
    write(
        &root,
        "cmd/app/BUILD.buri",
        &format!(
            "binary {{\n  outputs: [{{ platform: \"native\", variant: \"{variant}\" }}]\n}}\n"
        ),
    );
    write(&root, "cmd/app/main.buri", source);
    let mut command = Command::new(env!("CARGO_BIN_EXE_buri"));
    command
        .current_dir(&root)
        .args(["build", "//cmd/app"])
        .args(mode)
        .env("BURI_PROFILE", "1")
        // a dev build is written without a linker (`build/direct_elf.rs`)
        .env("BURI_LINKER", "mold");
    if let Some(home) = home {
        command.env("BURI_HOME", home);
    }
    let out = command.capped_output().unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        crate::ci::native_program_failed("archive_members", "the build failed", &all);
    }
    (
        root.join(format!(".buri/out/native/{variant}/cmd/app/app")),
        all,
    )
}

/// The count `counts`, a build's `BURI_PROFILE=1` output, gives for `name`.
fn count(counts: &str, name: &str) -> u64 {
    counts
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no count of {name}:\n{counts}"))
}

/// The archive members a build's link was handed.
fn members(counts: &str) -> u64 {
    count(counts, "archive members linked")
}

/// What `binary` printed, after it exited cleanly.
fn printed(binary: &Path) -> String {
    let out = Command::new(binary).capped_output().unwrap();
    assert!(out.status.success(), "{}: {:?}", binary.display(), out);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// mold, which is the only linker that reads every member it is handed.
fn mold_or_missing() -> bool {
    let found = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("ld.mold").is_file()));
    found || crate::ci::missing("archive_members", "`mold` is not on PATH")
}

/// **A program that only prints is handed a fraction of the archives, and
/// runs.** A count of zero is a link handed the whole archives.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn a_program_that_only_prints_is_handed_a_fraction_of_the_archives() {
    if !mold_or_missing() {
        return;
    }
    for (backend, mode) in crate::e2e::build_modes() {
        let (binary, counts) = built("hello", HELLO, backend, mode, None);
        let members = members(&counts);
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        assert!(
            members > 0 && members <= HELLO_MOST,
            "on {backend}, a program that only prints was handed {members} archive members, \
             and at most {HELLO_MOST} were expected"
        );
    }
}

/// **A program that serves is handed the members serving needs, and runs.**
/// More than a program that only prints, so the count follows the program.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn a_program_that_serves_is_handed_what_serving_needs() {
    if !mold_or_missing() {
        return;
    }
    for (backend, mode) in crate::e2e::build_modes() {
        let hello = members(&built("hello-beside", HELLO, backend, mode, None).1);
        let (binary, counts) = built("serves", SERVES, backend, mode, None);
        let serves = members(&counts);
        assert_eq!(printed(&binary), "bound true\n", "{backend}");
        assert!(
            serves > hello,
            "on {backend}, a program that serves was handed {serves} archive members and one \
             that only prints {hello}"
        );
    }
}

/// **The toolchain's `libgcc.a` is read for the first link and not again.**
/// Its members' symbols and the member files a link needs are kept under
/// `~/.buri`, so the next link, in a process of its own, is handed the same
/// members without reading the file.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn the_toolchains_libgcc_is_read_once() {
    if !mold_or_missing() {
        return;
    }
    let read = "toolchain archive bytes read";
    for (backend, mode) in crate::e2e::build_modes() {
        let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("archive-members-{}", std::process::id()))
            .join(format!("home-{backend}"));
        let _ = std::fs::remove_dir_all(&home);
        let (_, first) = built("libgcc-first", HELLO, backend, mode, Some(&home));
        let (binary, second) = built("libgcc-second", HELLO, backend, mode, Some(&home));
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        assert!(
            count(&first, read) > 0,
            "on {backend}, the first link read none of libgcc.a:\n{first}"
        );
        assert_eq!(
            count(&second, read),
            0,
            "on {backend}, the second link read libgcc.a"
        );
        assert_eq!(
            handed(&second),
            handed(&first),
            "on {backend}, the second link was handed other members"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// The member files a build looked for on disk.
fn checks(counts: &str) -> u64 {
    count(counts, "archive member files checked")
}

/// The members of the host's `libgcc.a` a build's link was handed.
fn toolchain(counts: &str) -> u64 {
    count(counts, "toolchain archive members linked")
}

/// Every member file a build's link was handed: the baked archives' and
/// `libgcc.a`'s.
fn handed(counts: &str) -> u64 {
    members(counts) + toolchain(counts)
}

/// The most members of `libgcc.a` a program that only prints may be handed.
/// The host's has about 400; such a program needed 49 when this was
/// written.
const LIBGCC_MOST: u64 = 100;

/// **A program that only prints is handed a fraction of the host's
/// `libgcc.a`, and runs.** A whole `libgcc.a` is about 400 members, and mold
/// reads every one.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn a_program_that_only_prints_is_handed_a_fraction_of_libgcc() {
    if !mold_or_missing() {
        return;
    }
    for (backend, mode) in crate::e2e::build_modes() {
        let (binary, counts) = built("libgcc-cut", HELLO, backend, mode, None);
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        let handed = toolchain(&counts);
        assert!(
            handed <= LIBGCC_MOST,
            "on {backend}, a program that only prints was handed {handed} members of \
             libgcc.a, and at most {LIBGCC_MOST} were expected"
        );
    }
}

/// `~/.buri` for one test and backend, emptied.
fn fresh_home(test: &str, backend: &str) -> PathBuf {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("archive-members-{}", std::process::id()))
        .join(format!("{test}-home-{backend}"));
    let _ = std::fs::remove_dir_all(&home);
    home
}

/// **A link looks for the member files no earlier link wrote, and no others.**
/// The first link under a `~/.buri` writes the members it needs; the next,
/// in a process of its own, finds them listed there and looks for none.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn member_files_are_looked_for_once() {
    if !mold_or_missing() {
        return;
    }
    for (backend, mode) in crate::e2e::build_modes() {
        let home = fresh_home("once", backend);
        let (_, first) = built("once-first", HELLO, backend, mode, Some(&home));
        let (binary, second) = built("once-second", HELLO, backend, mode, Some(&home));
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        assert_eq!(
            checks(&first),
            handed(&first),
            "on {backend}, the first link didn't look for each member it was handed:\n{first}"
        );
        assert_eq!(
            checks(&second),
            0,
            "on {backend}, the second link looked for member files again:\n{second}"
        );
        assert_eq!(handed(&second), handed(&first), "{backend}");
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// **A lost list of member files doesn't break a build.** With the list
/// that says which member files are written gone from `~/.buri`, the next
/// link looks for each member again, finds the files there, and links.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn a_lost_list_of_member_files_is_made_again() {
    if !mold_or_missing() {
        return;
    }
    for (backend, mode) in crate::e2e::build_modes() {
        let home = fresh_home("lost", backend);
        let (_, first) = built("lost-first", HELLO, backend, mode, Some(&home));
        for dir in std::fs::read_dir(home.join("archive-members")).unwrap() {
            std::fs::remove_file(dir.unwrap().path().join("written")).unwrap();
        }
        let (binary, second) = built("lost-second", HELLO, backend, mode, Some(&home));
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        assert_eq!(
            checks(&second),
            handed(&first),
            "on {backend}, the link after the list was lost didn't look for each member:\n{second}"
        );
        let (_, third) = built("lost-third", HELLO, backend, mode, Some(&home));
        assert_eq!(
            checks(&third),
            0,
            "on {backend}, the list wasn't made again:\n{third}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// **Member files deleted from `~/.buri` don't break a build.** The link
/// after the deletion still links, with the whole archives, and the one after
/// that writes the members again and is handed them.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
fn deleted_member_files_are_written_again() {
    if !mold_or_missing() {
        return;
    }
    for (backend, mode) in crate::e2e::build_modes() {
        let home = fresh_home("deleted", backend);
        let (_, first) = built("deleted-first", HELLO, backend, mode, Some(&home));
        let mut deleted = 0;
        for dir in std::fs::read_dir(home.join("archive-members")).unwrap() {
            for file in std::fs::read_dir(dir.unwrap().path()).unwrap() {
                let path = file.unwrap().path();
                if path.extension().is_some_and(|e| e == "o") {
                    std::fs::remove_file(path).unwrap();
                    deleted += 1;
                }
            }
        }
        assert_eq!(deleted, handed(&first), "{backend}");
        let (binary, _) = built("deleted-second", HELLO, backend, mode, Some(&home));
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        let (binary, third) = built("deleted-third", HELLO, backend, mode, Some(&home));
        assert_eq!(printed(&binary), "hello\n", "{backend}");
        assert_eq!(
            checks(&third),
            handed(&third),
            "on {backend}, a link after the failed one didn't look for its members:\n{third}"
        );
        assert_eq!(handed(&third), handed(&first), "{backend}");
        let _ = std::fs::remove_dir_all(&home);
    }
}

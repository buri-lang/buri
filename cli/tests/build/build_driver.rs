//! What `buri build` does around the compiler: checking a native artifact
//! is reproducible, refusing an output this machine can't build, writing an
//! artifact where something is in the way, a cache that rotted, the C driver
//! and linker a link runs through, and the program store macOS runs test
//! runners from.
use crate::harness::hang::{Capped, CappedChild};
use crate::harness::*;

const NATIVE_MAIN: &str = r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    io.println(ctx, "native").mapErr(fn(_e) => "could not write to standard output")
}
"#;

const NODE_MAIN: &str = r#"from "node" import { NodeHost };

export fn main(host: NodeHost): Result<(), Str> {
    .Ok(())
}
"#;

/// A repository with `//cmd/app` built for `outputs` and a library beside it.
fn repository(outputs: &str, main: &str) -> Scratch {
    let scratch = Scratch::repo("build-driver");
    scratch.write(
        "cmd/app/BUILD.buri",
        &format!("binary {{\n    outputs: [\n{outputs}    ]\n}}\n"),
    );
    scratch.write("cmd/app/main.buri", main);
    scratch.write("lib/one/BUILD.buri", "library {}\n");
    scratch.write("lib/one/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch
}

/// The only directory under `dir`: the host's variant under `.buri/out/native`.
fn only_entry(dir: &std::path::Path) -> String {
    let names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    let [name] = names.as_slice() else {
        panic!("{} holds {names:?}", dir.display())
    };
    name.clone()
}

/// A native artifact built twice compares its objects and its executable, and
/// says so under `--verbose`; a library has nothing to compare.
#[test]
fn a_native_artifact_is_checked_for_reproducibility() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let verbose = scratch.run(&[
        "build",
        "--check-reproducible",
        "--verbose",
        "//cmd/app",
        "//lib/one",
    ]);
    verbose
        .ok()
        .says("//cmd/app is reproducible (")
        .says(" objects)");
    let quiet = scratch.run(&["build", "--check-reproducible", "//cmd/app"]);
    quiet.ok();
    assert_eq!(
        quiet.all(),
        "",
        "a reproducible artifact is checked quietly"
    );
    scratch
        .run(&["build", "--check-reproducible", "--verbose", "//lib/one"])
        .ok()
        .says("nothing to build");
}

/// A macOS variant that isn't this machine's has no native artifact here, and
/// `--check-reproducible` refuses it before building anything.
#[test]
fn check_reproducible_refuses_another_machine_s_macos_output() {
    let other = if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        "x86_64"
    } else {
        "arm64"
    };
    let variant = format!("macos-{other}");
    let scratch = repository(
        &format!("        {{ platform: \"native\", variant: \"{variant}\" }},\n"),
        NATIVE_MAIN,
    );
    scratch
        .run(&["build", "--check-reproducible", "//cmd/app"])
        .exits(1)
        .says(&format!("error: no native artifact for {variant}"));
}

/// Something at the artifact's directory that isn't a directory: the build
/// says it can't write there, from the cache and when it compiles afresh.
#[test]
fn an_artifact_that_cannot_be_written_is_an_error() {
    let scratch = repository("        { platform: \"node\" },\n", NODE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    std::fs::remove_dir_all(scratch.path(".buri/out/node/cmd/app")).unwrap();
    scratch.write(".buri/out/node/cmd/app", "in the way\n");
    scratch
        .run(&["build", "//cmd/app"])
        .exits(1)
        .says("cannot write ")
        .says("app.mjs");
    scratch
        .run(&["build", "--force", "//cmd/app"])
        .exits(1)
        .says("cannot write ")
        .says("app.mjs");
}

/// The same for a native executable.
#[test]
fn a_native_artifact_that_cannot_be_written_is_an_error() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    let variant = only_entry(&scratch.path(".buri/out/native"));
    let dir = format!(".buri/out/native/{variant}/cmd/app");
    std::fs::remove_dir_all(scratch.path(&dir)).unwrap();
    scratch.write(&dir, "in the way\n");
    scratch
        .run(&["build", "//cmd/app"])
        .exits(1)
        .says("cannot write ")
        .says("/cmd/app/app");
    scratch
        .run(&["build", "--force", "//cmd/app"])
        .exits(1)
        .says("cannot write ")
        .says("/cmd/app/app");
}

/// A cache lock older than any live process's, as a build killed mid-wipe
/// leaves, is taken: another toolchain's cache is still emptied, and the build
/// compiles afresh rather than waiting on a process that is gone.
#[test]
fn a_cache_lock_a_crashed_build_left_is_taken() {
    let scratch = repository("        { platform: \"node\" },\n", NODE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    scratch.write(".buri/cache/.toolchain", "another toolchain");
    let lock = scratch.write(".buri/cache/.lock", "");
    let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(an_hour_ago)
        .unwrap();
    scratch
        .run(&["build", "--explain", "//cmd/app"])
        .ok()
        .says("run    link //cmd/app node");
    // A build that waited the lock out goes on without taking it.
    assert!(!lock.exists(), "the stale lock is still there");
}

/// A cache lock some live build holds is waited on for ten seconds, then the
/// build goes on without it: its own entries still serve it, and another
/// toolchain's cache and the lock are left as they were.
#[test]
fn a_build_gives_up_on_a_held_cache_lock_and_goes_on() {
    let scratch = repository("        { platform: \"node\" },\n", NODE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    scratch.write(".buri/cache/.toolchain", "another toolchain");
    let stray = scratch.write(".buri/cache/stray", "another toolchain's entry\n");
    let lock = scratch.write(".buri/cache/.lock", "");
    // Dated ahead, so however slowly this machine runs, the lock is never old
    // enough to be taken for a crashed build's.
    let an_hour_ahead = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(an_hour_ahead)
        .unwrap();
    scratch
        .run(&["build", "--explain", "//cmd/app"])
        .ok()
        .says("cached link //cmd/app node");
    assert!(lock.exists(), "the build took a lock another build holds");
    assert!(
        stray.exists(),
        "the build emptied the cache without the lock"
    );
}

/// Every entry in the cache cut to half its length, as a crash or a full disk
/// can leave it: the next build rebuilds what it needs, and the program runs.
/// Each is cut in place, then each record (an entry that isn't an object or
/// an executable) is cut and written as a new file, as a filesystem without
/// extended attributes leaves it.
#[test]
fn a_truncated_cache_is_rebuilt_without_a_clean() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    for new_file in [false, true] {
        let entries = cache_entries(&scratch);
        assert!(!entries.is_empty(), "the build cached nothing");
        for entry in &entries {
            let bytes = std::fs::read(entry).unwrap();
            let half = &bytes[..bytes.len() / 2];
            let binary = [&b"\x7fELF"[..], &0xfeed_facf_u32.to_le_bytes()]
                .iter()
                .any(|magic| bytes.starts_with(magic));
            if new_file && binary {
                continue;
            }
            if new_file {
                std::fs::remove_file(entry).unwrap();
                std::fs::write(entry, half).unwrap();
            } else {
                let file = std::fs::File::options().write(true).open(entry).unwrap();
                file.set_len(half.len() as u64).unwrap();
            }
        }
        scratch.run(&["build", "//cmd/app"]).ok();
        scratch.run(&["run", "//cmd/app"]).ok().says("native");
    }
}

/// Every object file in the cache overwritten with zeros, its length kept:
/// a build after an edit compiles those units again rather than linking the
/// zeros.
#[test]
fn a_cached_object_overwritten_in_place_is_compiled_again() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    let mut zeroed = 0;
    for entry in cache_entries(&scratch) {
        let bytes = std::fs::read(&entry).unwrap();
        if is_relocatable_object(&bytes) {
            std::fs::write(&entry, vec![0; bytes.len()]).unwrap();
            zeroed += 1;
        }
    }
    assert!(zeroed > 0, "the cache holds no object files");
    scratch.edit("cmd/app/main.buri", "ctx, \"native\"", "ctx, \"edited\"");
    scratch.run_with_env(&["build", "//cmd/app"], A_LINKER).ok();
    scratch
        .run_with_env(&["run", "//cmd/app"], A_LINKER)
        .ok()
        .says("edited");
}

/// Every archive in the cache overwritten with zeros, its length kept: the
/// runtime archive everywhere, and on Linux the musl sysroot's `libc.a` and
/// `libunwind.a`. Each is hard-linked into every link directory, so a tool
/// that edits one there in place, or a disk that damages it, reaches the
/// cache. A build after an edit links the archives' real bytes again, with
/// a linker, which is what reads them.
#[test]
fn a_cached_archive_overwritten_in_place_is_staged_again() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run_with_env(&["build", "//cmd/app"], A_LINKER).ok();
    let mut zeroed = 0;
    for entry in cache_entries(&scratch) {
        let bytes = std::fs::read(&entry).unwrap();
        if bytes.starts_with(b"!<arch>\n") {
            std::fs::write(&entry, vec![0; bytes.len()]).unwrap();
            zeroed += 1;
        }
    }
    assert!(zeroed > 0, "the cache holds no archives");
    scratch.edit("cmd/app/main.buri", "ctx, \"native\"", "ctx, \"edited\"");
    scratch.run_with_env(&["build", "//cmd/app"], A_LINKER).ok();
    scratch
        .run_with_env(&["run", "//cmd/app"], A_LINKER)
        .ok()
        .says("edited");
}

/// A link directory that can't be written, beside a cache that can't take the
/// edited unit: the build is refused by the object it could not write, rather
/// than linking without it.
#[test]
fn an_unwritable_link_directory_is_refused_by_the_object() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    let mut dirs = vec![scratch.path(".buri/cache")];
    for top in [".buri/cache", ".buri/link"] {
        for dir in std::fs::read_dir(scratch.path(top)).unwrap().flatten() {
            if dir.path().is_dir() {
                dirs.push(dir.path());
            }
        }
    }
    scratch.edit("cmd/app/main.buri", "ctx, \"native\"", "ctx, \"edited\"");
    let restricted: Vec<Restricted> = dirs.iter().map(|dir| restrict(dir, 0o555)).collect();
    let built = scratch.run(&["build", "//cmd/app"]);
    drop(restricted);
    built.exits(1).says("cannot write").says(".o:");
}

/// A cache that can't take an edited unit: the unit's object is linked from
/// the link directory, and a forced build after it, which finds the object
/// there from the last link, links it again.
#[test]
fn a_unit_the_cache_cannot_take_links_again_when_forced() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run_with_env(&["build", "//cmd/app"], A_LINKER).ok();
    let mut dirs = vec![scratch.path(".buri/cache")];
    for dir in std::fs::read_dir(scratch.path(".buri/cache"))
        .unwrap()
        .flatten()
    {
        if dir.path().is_dir() {
            dirs.push(dir.path());
        }
    }
    scratch.edit("cmd/app/main.buri", "ctx, \"native\"", "ctx, \"edited\"");
    let restricted: Vec<Restricted> = dirs.iter().map(|dir| restrict(dir, 0o555)).collect();
    let built = scratch.run_with_env(&["build", "//cmd/app"], A_LINKER);
    let forced = scratch.run_with_env(&["build", "--force", "//cmd/app"], A_LINKER);
    drop(restricted);
    built.ok();
    forced.ok();
    scratch
        .run_with_env(&["run", "//cmd/app"], A_LINKER)
        .ok()
        .says("edited");
}

/// The files under `.buri/cache`'s two-character directories, which is where
/// its entries are.
fn cache_entries(scratch: &Scratch) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for dir in std::fs::read_dir(scratch.path(".buri/cache"))
        .unwrap()
        .flatten()
    {
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        out.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_file()));
    }
    out
}

/// A Mach-O or ELF object file, not yet linked.
fn is_relocatable_object(bytes: &[u8]) -> bool {
    let at = |range: std::ops::Range<usize>| bytes.get(range).unwrap_or_default();
    (at(0..4) == [0xcf, 0xfa, 0xed, 0xfe] && at(12..16) == [1, 0, 0, 0])
        || (at(0..4) == *b"\x7fELF" && at(16..18) == [1, 0])
}

/// `CC` names the C driver a linker's link runs through, by name on `PATH` or
/// by path, and one that isn't there is refused by the name it was given.
///
/// The driver is the `CC` this suite was given, else `cc`. A dev shell's `cc`
/// can be a gcc with no musl driver beside it, which can't link for musl; on
/// Ubuntu, with no `CC`, the link goes through the machine's `musl-gcc`.
#[test]
fn the_link_runs_through_the_c_driver_cc_names() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    fn with_cc(cc: &str) -> Vec<(&str, &str)> {
        [&[("CC", cc)][..], A_LINKER].concat()
    }
    for missing in ["no-such-cc", "/nowhere/cc"] {
        scratch
            .run_with_env(&["build", "--force", "//cmd/app"], &with_cc(missing))
            .exits(1)
            .says(&format!(
                "error: no C compiler on PATH to drive the link (looked for `{missing}`)"
            ));
    }
    let given = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let cc = std::process::Command::new("sh")
        .args(["-c", &format!("command -v '{given}'")])
        .capped_output()
        .unwrap();
    let cc = String::from_utf8_lossy(&cc.stdout).trim().to_string();
    assert!(cc.starts_with('/'), "no `{given}` on PATH: {cc:?}");
    scratch
        .run_with_env(&["build", "--force", "//cmd/app"], &with_cc(&cc))
        .ok()
        .says("/cmd/app/app (");
    // A relative path is from where `buri` runs.
    scratch.write_executable("tools/cc", &format!("#!/bin/sh\nexec {cc} \"$@\"\n"));
    scratch
        .run_with_env(&["build", "--force", "//cmd/app"], &with_cc("tools/cc"))
        .ok()
        .says("/cmd/app/app (");
    // A file that isn't a program is there, and can't be run.
    let not_a_program = scratch
        .write("tools/notes", "not a program\n")
        .display()
        .to_string();
    scratch
        .run_with_env(&["build", "--force", "//cmd/app"], &with_cc(&not_a_program))
        .exits(1)
        .says(&format!("error: cannot run {not_a_program}: "))
        .says("fix: install a C toolchain, or set `CC` to one");
}

/// A C driver whose link fails, where a linker links: the build and
/// `--check-reproducible` both say the link failed, with the linker's own
/// words and the command to rerun. The driver compiles, so on Linux it passes for a clang that can target musl
/// rather than giving way to the machine's `musl-gcc`.
#[test]
fn a_failing_link_reports_the_linker_s_output() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch.write_executable(
        "fake/cc",
        "#!/bin/sh\ncase \"$*\" in\n  *--version*) echo \"fake cc 1.0\"; exit 0 ;;\n  \
         *\" -c \"*) cat >/dev/null; exit 0 ;;\nesac\n\
         echo \"fake-ld: error: this linker links nothing\" >&2\nexit 1\n",
    );
    let cc = cc.display().to_string();
    let env = [&[("CC", cc.as_str())][..], A_LINKER].concat();
    for args in [
        &["build", "//cmd/app"][..],
        &["build", "--check-reproducible", "//cmd/app"],
    ] {
        scratch
            .run_with_env(args, &env)
            .exits(1)
            .says("error: the link failed (")
            .says("fake-ld: error: this linker links nothing")
            .says(&format!(" && {cc} "));
    }
}

/// A failed link's command to rerun starts lld or mold on four threads, not
/// one per core: past four, the threads mostly contend.
#[test]
fn a_failed_links_command_runs_the_linker_on_four_threads() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch.write_executable(
        "fake/cc",
        "#!/bin/sh\ncase \"$*\" in\n  *--version*) echo \"fake cc 1.0\"; exit 0 ;;\n  \
         *\" -c \"*) cat >/dev/null; exit 0 ;;\nesac\n\
         echo \"fake-ld: error: this linker links nothing\" >&2\nexit 1\n",
    );
    let cc = cc.display().to_string();
    let linkers: &[(&str, &str)] = if cfg!(target_os = "macos") {
        &[("lld", "ld64.lld")]
    } else {
        &[("lld", "ld.lld"), ("mold", "mold")]
    };
    for (linker, program) in linkers {
        let on_path = std::process::Command::new("sh")
            .args(["-c", &format!("command -v {program}")])
            .capped_output()
            .unwrap()
            .status
            .success();
        if !on_path {
            ci::missing(
                "build::build_driver",
                &format!("`{program}` is not on PATH"),
            );
            continue;
        }
        scratch
            .run_with_env(
                &["build", "//cmd/app"],
                &[("CC", &cc), ("BURI_LINKER", linker)],
            )
            .exits(1)
            .says(&format!(" -fuse-ld={linker} "))
            .says(" -Wl,--threads=4 ");
    }
}

/// `BURI_LINKER` picks the linker the driver runs, `cc` being the driver's own
/// default, and each links a program that runs. A linker the machine doesn't
/// have fails the link by name, with the way back to the driver's own.
#[test]
fn buri_linker_picks_the_linker() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let lld = if cfg!(target_os = "macos") {
        "ld64.lld"
    } else {
        "ld.lld"
    };
    let has_lld = std::process::Command::new("sh")
        .args(["-c", &format!("command -v {lld}")])
        .capped_output()
        .unwrap()
        .status
        .success();
    for linker in ["cc", "system", "lld", "anything else"] {
        let run = scratch.run_with_env(&["build", "//cmd/app"], &[("BURI_LINKER", linker)]);
        if linker == "lld" && !has_lld {
            run.exits(1)
                .says("error: the link failed (cc+lld)")
                .says("fix: if the C compiler does not understand the chosen linker, set `BURI_LINKER=cc`");
            continue;
        }
        run.ok();
        let variant = only_entry(&scratch.path(".buri/out/native"));
        let out = std::process::Command::new(
            scratch.path(&format!(".buri/out/native/{variant}/cmd/app/app")),
        )
        .capped_output()
        .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "native\n",
            "BURI_LINKER={linker}"
        );
    }
}

/// A Linux artifact carries no debug information, whichever linker links it,
/// and still runs. The backends write none for Buri code, so all of it was the
/// runtime's and the C library's, most of it for code the link dropped: the
/// linker copied and relocated it into every program.
///
/// A toolchain built for Valgrind keeps it, so a report's stacks reach past
/// musl's threads and name each frame's file and line.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_linux_artifact_carries_no_debug_information() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let on_path = |program: &str| {
        std::process::Command::new("sh")
            .args(["-c", &format!("command -v {program}")])
            .capped_output()
            .unwrap()
            .status
            .success()
    };
    for (linker, program) in [("cc", "cc"), ("lld", "ld.lld"), ("mold", "mold")] {
        if !on_path(program) {
            ci::missing(
                "build::build_driver",
                &format!("`{program}` is not on PATH"),
            );
        }
        scratch
            .run_with_env(
                &["build", "--force", "//cmd/app"],
                &[("BURI_LINKER", linker)],
            )
            .ok();
        let variant = only_entry(&scratch.path(".buri/out/native"));
        let app = scratch.path(&format!(".buri/out/native/{variant}/cmd/app/app"));
        let debug: Vec<String> = elf_section_names(&std::fs::read(&app).unwrap())
            .into_iter()
            .filter(|name| name.starts_with(".debug"))
            .collect();
        if cfg!(feature = "valgrind") {
            assert!(
                debug.iter().any(|name| name == ".debug_info"),
                "BURI_LINKER={linker} dropped the debug information Valgrind reads"
            );
        } else {
            assert!(debug.is_empty(), "BURI_LINKER={linker} kept {debug:?}");
        }
        let out = std::process::Command::new(&app).capped_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "native\n",
            "BURI_LINKER={linker}"
        );
    }
}

/// A macOS artifact exports no symbols, whichever linker links it, and still
/// runs. Nothing loads an executable, and a trie of every unit's functions
/// was about 6% of a large program's link.
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
#[test]
fn a_macos_artifact_exports_no_symbols() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    for (linker, program) in [("cc", "cc"), ("lld", "ld64.lld")] {
        let on_path = std::process::Command::new("sh")
            .args(["-c", &format!("command -v {program}")])
            .capped_output()
            .unwrap()
            .status
            .success();
        if !on_path {
            ci::missing(
                "build::build_driver",
                &format!("`{program}` is not on PATH"),
            );
        }
        scratch
            .run_with_env(
                &["build", "--force", "//cmd/app"],
                &[("BURI_LINKER", linker)],
            )
            .ok();
        let variant = only_entry(&scratch.path(".buri/out/native"));
        let app = scratch.path(&format!(".buri/out/native/{variant}/cmd/app/app"));
        assert_eq!(
            macho_exports(&std::fs::read(&app).unwrap()),
            0,
            "BURI_LINKER={linker} exported symbols"
        );
        let out = std::process::Command::new(&app).capped_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "native\n",
            "BURI_LINKER={linker}"
        );
    }
}

/// How many export tries of a 64-bit Mach-O executable name anything, from
/// `LC_DYLD_EXPORTS_TRIE` or `LC_DYLD_INFO`'s export range. An empty trie is
/// a root with no terminal and no children, which Apple's linker still writes
/// and lld leaves out.
fn macho_exports(macho: &[u8]) -> u32 {
    let int = |at: usize| u32::from_le_bytes(macho[at..at + 4].try_into().unwrap());
    let names = |off: u32, size: u32| {
        let trie = &macho[off as usize..(off + size) as usize];
        u32::from(trie.iter().take(2).any(|b| *b != 0))
    };
    let mut at = 32;
    let mut tries = 0;
    for _ in 0..int(16) {
        match int(at) {
            0x8000_0033 => tries += names(int(at + 8), int(at + 12)),
            0x22 | 0x8000_0022 => tries += names(int(at + 40), int(at + 44)),
            _ => {}
        }
        at += int(at + 4) as usize;
    }
    tries
}

/// The section names of a 64-bit little-endian ELF file.
fn elf_section_names(elf: &[u8]) -> Vec<String> {
    let int = |at: usize, len: usize| -> usize {
        let mut bytes = [0u8; 8];
        bytes[..len].copy_from_slice(&elf[at..at + len]);
        u64::from_le_bytes(bytes) as usize
    };
    let (headers, size, count, names) = (int(0x28, 8), int(0x3a, 2), int(0x3c, 2), int(0x3e, 2));
    let header = |i: usize| headers + i * size;
    let table = int(header(names) + 0x18, 8);
    (0..count)
        .map(|i| {
            let start = table + int(header(i), 4);
            let end = start + elf[start..].iter().position(|&b| b == 0).unwrap();
            String::from_utf8_lossy(&elf[start..end]).into_owned()
        })
        .collect()
}

/// With neither `HOME` nor `BURI_HOME` there is nowhere to remember the linker
/// between runs: a host build links anyway, and a cross build, whose runtime
/// is cached under the home, is refused with what to set.
#[test]
fn a_build_with_no_home_directory() {
    // On Linux x86_64 the cross variant would be the host's own path.
    let outputs = if cfg!(target_os = "macos") {
        "        { platform: \"native\" },\n        { platform: \"native\", variant: \"linux-x86_64\" },\n"
    } else {
        "        { platform: \"native\" },\n"
    };
    let scratch = repository(outputs, NATIVE_MAIN);
    let homeless = |args: &[&str]| {
        let out = buri_command()
            .current_dir(&scratch.root)
            .args(args)
            .arg("--color=never")
            .env_remove("HOME")
            .env_remove("BURI_HOME")
            .capped_output()
            .unwrap();
        (
            out.status.code(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    };
    let host = format!(
        "native/{}-{}",
        std::env::consts::OS,
        if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        }
    );
    let (code, said) = homeless(&["build", "--force", &format!("--output={host}"), "//cmd/app"]);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("/cmd/app/app ("), "{said}");
    if cfg!(target_os = "macos") {
        let (code, said) = homeless(&[
            "build",
            "--force",
            "--output=native/linux-x86_64",
            "//cmd/app",
        ]);
        assert_eq!(code, Some(1), "{said}");
        assert!(
            said.contains("error: no home directory to cache the cross runtime under"),
            "{said}"
        );
        assert!(
            said.contains("fix: set `HOME`, or `BURI_HOME`, to a writable directory"),
            "{said}"
        );
    }
}

/// A repository whose one package has one native test, which passes.
fn one_test_package(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/one/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/one_test.buri\"]\n        backends: [NATIVE]\n    }\n}\n",
    );
    scratch.write("lib/one/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write(
        "lib/one/test/one_test.buri",
        "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/one\" import { one };\n\n\
         test \"one is one\" {\n    assert.equal(one(), 1);\n}\n",
    );
    scratch
}

/// Runs `check` with the path of a `BURI_HOME` whose program store can be
/// written to but not listed.
fn with_an_unlisted_store(scratch: &Scratch, check: impl FnOnce(&str)) {
    let unlisted = scratch.path("unlisted-home");
    std::fs::create_dir_all(unlisted.join("programs")).unwrap();
    let _store = restrict(&unlisted.join("programs"), 0o300);
    check(&unlisted.display().to_string());
}

/// A check that fails while the program store can't be listed still leaves a
/// scratch tree that can be deleted. A tree left unlistable once kept 21 GB
/// on disk that a forced worktree removal couldn't free.
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
#[test]
fn a_check_that_fails_on_an_unlisted_store_leaves_a_deletable_tree() {
    let scratch = one_test_package("build-driver-unlisted-failure");
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_an_unlisted_store(&scratch, |home| {
            scratch
                .run_with_env(&["test", "//lib/one"], &[("BURI_HOME", home), LINKED])
                .ok();
            panic!("a check that failed");
        });
    }));
    assert!(failed.is_err(), "the check didn't fail");
    std::fs::remove_dir_all(&scratch.root).expect("the scratch tree can't be deleted");
}

/// macOS checks each new executable file once, so a test runner runs as the
/// file in `$BURI_HOME/programs` that first held its bytes. An entry someone
/// wrote to isn't handed out, an entry nothing ran for hours is swept and
/// made again while one in use stays, a store that can't be listed still
/// works, and a home that can't hold the store leaves the runner as the linker
/// wrote it. The tests pass every time.
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
#[test]
fn a_test_runner_runs_from_the_program_store() {
    let scratch = one_test_package("build-driver-store");
    let home = scratch.path("home").display().to_string();
    let test = |home: &str| {
        scratch
            .run_with_env(&["test", "//lib/one"], &[("BURI_HOME", home), LINKED])
            .ok()
            .says("1 passed");
    };
    let clean = |home: &str| {
        scratch
            .run_with_env(&["clean"], &[("BURI_HOME", home)])
            .ok();
    };
    let variant = || only_entry(&scratch.path(".buri/out/native"));
    let runner = || scratch.path(&format!(".buri/out/native/{}/test-runner", variant()));
    let kept = || std::fs::read_link(runner()).ok();

    test(&home);
    let program = kept().expect("the runner is not a link into the store");
    assert!(
        program.starts_with(&home),
        "{} is outside the store",
        program.display()
    );
    test(&home);
    assert_eq!(
        kept().as_ref(),
        Some(&program),
        "a second run moved the runner"
    );

    std::fs::write(&program, "changed").unwrap();
    clean(&home);
    test(&home);
    assert_eq!(kept(), None, "an entry someone wrote to was handed out");

    let hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 60 * 60);
    for old in [
        program.parent().unwrap().to_path_buf(),
        scratch.path("home/programs/.swept"),
    ] {
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(hours_ago)
            .unwrap();
    }
    clean(&home);
    test(&home);
    assert_eq!(
        kept().as_ref(),
        Some(&program),
        "the stale entry wasn't made again"
    );
    assert_eq!(
        std::fs::read(&program).unwrap(),
        std::fs::read(runner()).unwrap()
    );

    // A sweep leaves an entry something ran lately, and a stale one that
    // something is starting, under its lock.
    use std::os::unix::fs::MetadataExt;
    let inode = || std::fs::metadata(&program).unwrap().ino();
    let made = inode();
    std::fs::File::open(scratch.path("home/programs/.swept"))
        .unwrap()
        .set_modified(hours_ago)
        .unwrap();
    clean(&home);
    test(&home);
    assert_eq!(
        kept().as_ref(),
        Some(&program),
        "a sweep took an entry in use"
    );
    for old in [
        program.parent().unwrap().to_path_buf(),
        scratch.path("home/programs/.swept"),
    ] {
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(hours_ago)
            .unwrap();
    }
    let starting = std::fs::File::open(program.parent().unwrap().join("lock")).unwrap();
    starting.lock_shared().unwrap();
    clean(&home);
    test(&home);
    drop(starting);
    assert_eq!(inode(), made, "a sweep took an entry under its lock");
    // A sweep takes a partial entry from a process that died building it, and
    // leaves one a process is building.
    let died = scratch.path("home/programs/.entry.died.partial");
    let building = scratch.path("home/programs/.entry.building.partial");
    for partial in [&died, &building] {
        std::fs::create_dir_all(partial).unwrap();
    }
    for old in [died.clone(), scratch.path("home/programs/.swept")] {
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(hours_ago)
            .unwrap();
    }
    clean(&home);
    test(&home);
    assert!(
        !died.exists(),
        "a sweep left a partial entry nothing is building"
    );
    assert!(building.exists(), "a sweep took an entry being built");
    // One whose time can't be kept is still handed out.
    let entry = program.parent().unwrap();
    let untouchable = restrict(entry, 0o300);
    clean(&home);
    test(&home);
    drop(untouchable);
    assert_eq!(
        kept().as_ref(),
        Some(&program),
        "an entry that can't be touched wasn't handed out"
    );

    // A store that can't be listed still hands out entries; one that can't be
    // made leaves the runner as the linker wrote it.
    with_an_unlisted_store(&scratch, |unlisted| {
        clean(unlisted);
        test(unlisted);
        assert!(
            kept().is_some_and(|p| p.starts_with(unlisted)),
            "an unlistable store handed out nothing"
        );
    });
    let blocked = scratch.path("blocked-home");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("programs"), "").unwrap();
    clean(&blocked.display().to_string());
    test(&blocked.display().to_string());
    assert_eq!(kept(), None, "a store under a file was used");
    let read_only = scratch.path("read-only-home");
    std::fs::create_dir_all(read_only.join("programs")).unwrap();
    let unwritable = restrict(&read_only.join("programs"), 0o500);
    clean(&read_only.display().to_string());
    test(&read_only.display().to_string());
    drop(unwritable);
    assert_eq!(kept(), None, "a read-only store was used");

    let file = scratch.write("home-is-a-file", "").display().to_string();
    clean(&file);
    test(&file);
    assert_eq!(kept(), None, "a store under a file was used");

    clean(&home);
    let homeless = buri_command()
        .current_dir(&scratch.root)
        .args(["test", "--color=never", "//lib/one"])
        .env_remove("HOME")
        .env_remove("BURI_HOME")
        .env(LINKED.0, LINKED.1)
        .capped_output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&homeless.stdout).contains("1 passed"),
        "{homeless:?}"
    );
    assert_eq!(kept(), None, "a run with no home used a store");
}

/// The shared test runner's claim, left by a run that crashed a day ago, is
/// taken and given back; one a live run holds is left alone, and this run
/// links its runner beside it. The tests pass either way.
#[test]
fn a_test_runner_claim_a_crashed_run_left_is_taken() {
    let scratch = Scratch::repo("build-driver-claim");
    scratch.write(
        "lib/one/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/one_test.buri\"]\n        backends: [NATIVE]\n    }\n}\n",
    );
    scratch.write("lib/one/lib.buri", "export fn one(): Int {\n    1\n}\n");
    let suite = |n: u32| {
        scratch.write(
            "lib/one/test/one_test.buri",
            &format!(
                "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/one\" import {{ one }};\n\n\
                 test \"one is one\" {{\n    assert.equal(one() * {n}, {n});\n}}\n"
            ),
        );
        scratch
            .run_with_env(&["test", "//lib/one"], &[LINKED])
            .ok()
            .says("1 passed");
    };
    suite(1);
    let lock = scratch.path(&format!(
        ".buri/out/native/{}/.test-runner.lock",
        only_entry(&scratch.path(".buri/out/native"))
    ));
    std::fs::write(&lock, "").unwrap();
    let a_day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(a_day_ago)
        .unwrap();
    suite(2);
    assert!(!lock.exists(), "the crashed run's claim is still there");
    std::fs::write(&lock, "").unwrap();
    suite(3);
    assert!(lock.exists(), "a live run's claim was taken");
}

/// Two suites whose test binaries link side by side leave the same outputs
/// whichever link finishes first.
///
/// Each suite has a timeout, so each links a binary of its own. `buri` is held
/// as each link reaches the shared runner file, and the test lets one through
/// before the other: `//lib/a` on one run, `//lib/b` on the next. Each run
/// starts from `buri clean`.
#[cfg(unix)]
#[test]
fn test_outputs_do_not_depend_on_which_link_finishes_first() {
    let scratch = Scratch::repo("build-driver-link-order");
    for name in ["a", "b"] {
        scratch.write(
            &format!("lib/{name}/BUILD.buri"),
            "library {\n    test {\n        sources: [\"test/t.buri\"]\n        timeout_seconds: 600\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/{name}/lib.buri"),
            "export fn one(): Int {\n    1\n}\n",
        );
        scratch.write(
            &format!("lib/{name}/test/t.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/{name}\" import {{ one }};\n\n\
                 test \"{name} is one\" {{\n    assert.equal(one(), 1);\n}}\n"
            ),
        );
    }
    // Every file under `.buri/out`, by path, with the bytes it reads as.
    let outputs = || {
        let mut found = Vec::new();
        let mut dirs = vec![scratch.path(".buri/out")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let bytes = std::fs::read(&path).unwrap_or_default();
                    let at = path.strip_prefix(&scratch.root).unwrap().to_path_buf();
                    found.push((at, bytes));
                }
            }
        }
        found.sort();
        found
    };
    let run = |first: &str, second: &str| {
        scratch.run(&["clean"]).ok();
        let held = crate::held::Held::new("build-driver-link-order");
        for name in [first, second] {
            held.hold("runner-claim", name);
            held.hold("runner-claimed", name);
        }
        let mut child = held.start_with_env(
            &scratch,
            &["test", "//...", "--jobs=2"],
            &[LINKED, ("BURI_TEST_MEMORY_BYTES", "1099511627776")],
        );
        // Both links stand at the shared file; `first` asks for it, and
        // `second` only once `first` has its answer.
        let waiting = held.reached("runner-claim", second);
        held.at("runner-claim", first, || {});
        let asked = held.reached("runner-claimed", first);
        waiting.go();
        let answered = held.reached("runner-claimed", second);
        asked.go();
        answered.go();
        assert!(child.capped_wait().unwrap().success(), "{}", held.printed());
        assert!(held.printed().contains("2 passed"), "{}", held.printed());
        outputs()
    };
    let a_first = run("a", "b");
    let b_first = run("b", "a");
    let names = |found: &[(std::path::PathBuf, Vec<u8>)]| {
        found
            .iter()
            .map(|(at, _)| at.display().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&a_first),
        names(&b_first),
        "the outputs differ by which link finished first"
    );
    assert!(
        a_first == b_first,
        "an output's bytes differ by which link finished first: {:?}",
        names(&a_first)
    );
}

/// A suite linked again beside a failing suite's kept binary runs its own
/// binary, and the failing suite still runs its own. Another run holds the
/// shared runner throughout, so the two suites' batch binary is linked under
/// the first suite's name, and the edit makes that suite link again.
#[test]
fn a_suite_linked_again_leaves_a_kept_binary_under_its_name_alone() {
    let scratch = Scratch::repo("build-driver-kept-name");
    for (name, answer) in [("a", 1), ("b", 2)] {
        scratch.write(
            &format!("lib/{name}/BUILD.buri"),
            "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/{name}/lib.buri"),
            "export fn one(): Int {\n    1\n}\n",
        );
        scratch.write(
            &format!("lib/{name}/test/t.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/{name}\" import {{ one }};\n\n\
                 test \"{name} is {answer}\" {{\n    assert.equal(one(), {answer});\n}}\n"
            ),
        );
    }
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    scratch.write(
        &format!(".buri/out/native/{os}-{arch}/.test-runner.lock"),
        "",
    );

    scratch
        .run(&["test", "//..."])
        .exits(1)
        .says("1 passed, 1 failed")
        .says("b is 2");
    scratch.write(
        "lib/a/test/t.buri",
        "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/a\" import { one };\n\n\
         test \"a is 1\" {\n    assert.equal(one(), 1);\n}\n\ntest \"a is still 1\" {\n    assert.equal(one(), 1);\n}\n",
    );
    scratch
        .run(&["test", "//..."])
        .exits(1)
        .says("2 passed, 1 failed")
        .says("b is 2");
}

/// A tag's `doc` is how a policy says why, so a tag without one breaks the
/// policy with no reason under it.
#[test]
fn a_tag_without_a_doc_gives_no_reason() {
    for (case, target, code) in [
        ("platform_violation", "//cmd/web", "[platform-violation]"),
        ("tag_violation", "//cmd/web", "[tag-conflict]"),
    ] {
        let scratch = Scratch::copy_of(
            "build-driver-tags",
            &tests_dir().join(format!("repositories/tags/{case}/repo")),
        );
        let repo = scratch.read("REPO.buri");
        let undocumented: String = repo
            .lines()
            .filter(|l| !l.trim_start().starts_with("doc:"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_ne!(repo, undocumented, "{case} documents no tag");
        scratch.write("REPO.buri", &undocumented);
        scratch
            .run(&["lint", target])
            .exits(1)
            .says(code)
            .silent_about("\": ");
    }
}

/// A binary at the repository's root is named after the root's directory.
#[test]
fn a_binary_at_the_root_is_named_after_its_directory() {
    let scratch = Scratch::repo("build-driver-root");
    scratch.write(
        "BUILD.buri",
        "binary {\n    outputs: [\n        { platform: \"node\" },\n    ]\n}\n",
    );
    scratch.write("main.buri", NODE_MAIN);
    let name = scratch
        .root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    scratch
        .run(&["build"])
        .ok()
        .says(&format!(".buri/out/node/{name}.mjs ("));
}

/// A C driver that links through the real one and answers a dry run (`-###`)
/// the way `FAKE_DRY` says.
const DRY_RUN_DRIVER: &str = r#"#!/bin/sh
dry=
for a in "$@"; do [ "$a" = "-###" ] && dry=1; done
if [ -n "$dry" ]; then
  q=""
  for a in "$@"; do q="$q \"$a\""; done
  case "$FAKE_DRY" in
    error) echo 'clang: error: no dry run here' >&2 ;;
    two) echo " \"/usr/bin/false\"$q" >&2; echo " \"/usr/bin/false\"$q" >&2 ;;
    relative) echo " \"ld\"$q" >&2 ;;
    script) echo " \"$0\"$q" >&2 ;;
    no-objects) echo ' "/usr/bin/false" "-o" "artifact"' >&2 ;;
    failing) echo " \"/usr/bin/false\"$q" >&2 ;;
    missing) echo " \"/nowhere/ld\"$q" >&2 ;;
  esac
  exit 0
fi
exec "$REAL_CC" "$@"
"#;

/// The link replays the linker command a driver's dry run printed, and goes
/// through the driver whenever that command can't be replayed: an error, two
/// commands, a linker named by a relative path or a script, a command that
/// doesn't name the objects, one that fails when it runs, or a linker that
/// isn't there. Each still links a program that runs, from scratch and again.
///
/// The driver forwards to the `CC` this suite was given. On Linux a `cc` that
/// is a gcc can't target musl, so the link would skip the driver for `musl-gcc`.
#[test]
fn a_dry_run_the_link_cannot_replay_goes_through_the_driver() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let driver = scratch
        .write_executable("fake/cc", DRY_RUN_DRIVER)
        .display()
        .to_string();
    let real_cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let real = std::process::Command::new("sh")
        .args(["-c", &format!("command -v '{real_cc}'")])
        .capped_output()
        .unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    for mode in [
        "error",
        "two",
        "relative",
        "script",
        "no-objects",
        "failing",
        "missing",
    ] {
        let home = scratch.path(&format!("home-{mode}")).display().to_string();
        let env = [
            &[
                ("CC", driver.as_str()),
                ("REAL_CC", real.as_str()),
                ("FAKE_DRY", mode),
                ("BURI_HOME", home.as_str()),
            ][..],
            A_LINKER,
        ]
        .concat();
        for args in [
            &["build", "//cmd/app"][..],
            &["build", "--force", "//cmd/app"],
        ] {
            scratch.run_with_env(args, &env).ok();
            let variant = only_entry(&scratch.path(".buri/out/native"));
            let out = std::process::Command::new(
                scratch.path(&format!(".buri/out/native/{variant}/cmd/app/app")),
            )
            .capped_output()
            .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "native\n",
                "FAKE_DRY={mode}"
            );
        }
    }
}

/// A repository platform's `assets` land beside each artifact at their own
/// paths, and an asset the platform doesn't have is refused by name.
#[test]
fn a_platform_s_assets_are_copied_and_a_missing_one_is_refused() {
    let scratch = Scratch::copy_of(
        "build-driver-assets",
        &tests_dir().join("repositories/custom-platforms/platform_rules/repo"),
    );
    scratch.edit(
        "platform/pair/BUILD.buri",
        "platform {\n",
        "platform {\n    assets: [\"style/site.css\"]\n",
    );
    scratch
        .run(&["build", "//cmd/app"])
        .exits(1)
        .says("error: style/site.css does not exist [unknown-source]")
        .says("copying it failed");
    scratch.write("platform/pair/style/site.css", "body {}\n");
    scratch.run(&["build", "//cmd/app"]).ok();
    assert_eq!(
        scratch.read(".buri/out/platform/pair/cmd/app/style/site.css"),
        "body {}\n"
    );
}

/// A cache nothing can be written into: the build after an edit compiles,
/// links and writes the program anyway, without keeping any of it.
#[test]
fn a_cache_that_cannot_be_written_still_builds() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    scratch.edit("cmd/app/main.buri", "ctx, \"native\"", "ctx, \"edited\"");
    let cache = scratch.path(".buri/cache");
    let unwritable = restrict_tree(&cache, 0o555, 0o555);
    let built = scratch.run(&["build", "//cmd/app"]);
    drop(unwritable);
    built.ok();
    scratch.run(&["run", "//cmd/app"]).ok().says("edited");
}

/// Another toolchain's cache entries go even when there is nowhere to move
/// them aside, and a cache whose directory can't be listed keeps its entries.
#[test]
fn another_toolchain_s_cache_is_emptied_without_a_trash_directory() {
    let scratch = repository("        { platform: \"node\" },\n", NODE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    scratch.write(".buri/cache/.toolchain", "another toolchain");
    scratch.write(".buri/cache/stray", "another toolchain's entry\n");
    scratch.write(".buri/cache/zz/old", "another toolchain's entry\n");
    scratch.write(".buri/trash", "in the way\n");
    scratch.run(&["build", "//cmd/app"]).ok();
    assert!(
        !scratch.path(".buri/cache/stray").exists(),
        "another toolchain's file entry is still there"
    );
    assert!(
        !scratch.path(".buri/cache/zz").exists(),
        "another toolchain's directory is still there"
    );

    scratch.write(".buri/cache/.toolchain", "another toolchain");
    let cache = scratch.path(".buri/cache");
    let unlisted = restrict(&cache, 0o300);
    let built = scratch.run(&["build", "//cmd/app"]);
    drop(unlisted);
    built.ok().says(".buri/out/node/cmd/app/app.mjs (");
}

/// The linker's identity is remembered under `BURI_HOME`. A record cut short,
/// one that isn't a digest, and a directory where the record goes are each
/// asked again, and the edited program still builds and runs.
#[test]
fn a_damaged_linker_record_is_asked_again() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let home = scratch.path("home").display().to_string();
    let env = [("BURI_HOME", home.as_str())];
    scratch.run_with_env(&["build", "//cmd/app"], &env).ok();
    let records = || -> Vec<std::path::PathBuf> {
        std::fs::read_dir(scratch.path("home/linker-identity"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect()
    };
    assert!(!records().is_empty(), "the build remembered no linker");
    let mut said = "native";
    for how in ["short", "not hex", "a directory"] {
        for record in records() {
            match how {
                "short" => std::fs::write(&record, "short").unwrap(),
                "not hex" => std::fs::write(&record, "z".repeat(64)).unwrap(),
                _ => {
                    std::fs::remove_file(&record).unwrap();
                    std::fs::create_dir_all(record.join("in-the-way")).unwrap();
                }
            }
        }
        scratch.edit(
            "cmd/app/main.buri",
            &format!("ctx, \"{said}\""),
            &format!("ctx, \"{how}\""),
        );
        said = how;
        scratch.run_with_env(&["build", "//cmd/app"], &env).ok();
        scratch
            .run_with_env(&["run", "//cmd/app"], &env)
            .ok()
            .says(how);
    }
}

/// A cross link drives the C driver with `--target=`, so a driver that can't
/// compile for the target, or can't be run at all, is refused before anything
/// is built.
#[test]
fn a_cross_link_needs_a_c_driver_that_takes_a_target() {
    let (variant, triple) = if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        ("linux-arm64", "aarch64-unknown-linux-musl")
    } else {
        ("linux-x86_64", "x86_64-unknown-linux-musl")
    };
    let scratch = repository(
        &format!("        {{ platform: \"native\", variant: \"{variant}\" }},\n"),
        NATIVE_MAIN,
    );
    let refuses = scratch
        .write_executable("fake/cc", "#!/bin/sh\nexit 1\n")
        .display()
        .to_string();
    let not_a_program = scratch
        .write("fake/notes", "not a program\n")
        .display()
        .to_string();
    for cc in [refuses, not_a_program] {
        scratch
            .run_with_env(&["build", "//cmd/app"], &[("CC", &cc)])
            .exits(1)
            .says(&format!(
                "error: the C driver cannot be pointed at {triple}, so it cannot cross-link"
            ))
            .says("fix: install a clang that understands `--target=`, or set `CC` to one");
    }
}

/// `BURI_MUSL` is a question about a Linux link. Elsewhere it's ignored. On
/// Linux a value that isn't a libc is refused, `off` links against glibc
/// through the dynamic loader, and `baked` and `system` each link with musl
/// or say why they can't. A toolchain that links with its baked musl has a
/// musl runtime, and `off` refuses it rather than build a program that crashes.
#[test]
fn buri_musl_forces_the_libc_of_a_linux_link() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let build = |value: &str| {
        scratch.run_with_env(&["build", "--force", "//cmd/app"], &[("BURI_MUSL", value)])
    };
    if !cfg!(target_os = "linux") {
        build("bogus").ok();
        return;
    }
    build("bogus")
        .exits(1)
        .says("`BURI_MUSL=bogus` is not a libc this toolchain can be forced to")
        .says("set `BURI_MUSL` to `baked`, `system` or `off`");
    let program = || {
        let variant = only_entry(&scratch.path(".buri/out/native"));
        std::fs::read(scratch.path(&format!(".buri/out/native/{variant}/cmd/app/app"))).unwrap()
    };
    let interpreted = |bytes: &[u8]| bytes.windows(b"/ld-linux".len()).any(|w| w == b"/ld-linux");
    let musl_runtime = build("baked").code == 0;
    if musl_runtime {
        build("off")
            .exits(1)
            .says("`BURI_MUSL=off` links against glibc, but this toolchain's runtime was built against musl")
            .says("fix: unset `BURI_MUSL` to link against musl");
    }
    for (value, glibc, refusal) in [
        (
            "off",
            true,
            "this toolchain's runtime was built against musl",
        ),
        (
            "baked",
            false,
            "`BURI_MUSL=baked` was set, so no musl driver on PATH was tried",
        ),
        (
            "system",
            false,
            "`BURI_MUSL=system` was set, so the baked musl sysroot was not tried",
        ),
    ] {
        let run = build(value);
        if run.code == 0 {
            assert_eq!(
                interpreted(&program()),
                glibc,
                "BURI_MUSL={value} linked the wrong libc"
            );
            scratch
                .run_with_env(&["run", "//cmd/app"], &[("BURI_MUSL", value)])
                .ok()
                .says("native");
        } else {
            run.exits(1).says(refusal);
        }
    }
}

/// A C driver that targets musl itself, as Alpine's gcc does, links the
/// program through the machine's musl driver: under `BURI_MUSL=system`, and
/// under a named linker, which links through the driver too.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_c_driver_that_is_musl_s_own_links_the_program() {
    let musl = std::process::Command::new("sh")
        .args([
            "-c",
            "command -v musl-gcc || command -v musl-clang || \
             { cc -dumpmachine | grep -q musl && command -v cc; }",
        ])
        .capped_output()
        .unwrap();
    let musl = String::from_utf8_lossy(&musl.stdout).trim().to_string();
    if musl.is_empty() {
        ci::missing(
            "build::build_driver",
            "neither a musl driver nor a musl `cc` is on PATH",
        );
        return;
    }
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    // A driver that says it targets musl, as Alpine's `cc` does, and can't be
    // pointed at another target.
    let cc = scratch
        .write_executable(
            "fake/cc",
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n  -dumpmachine) echo x86_64-alpine-linux-musl ;;\n  \
                 *--target=*) exit 1 ;;\n  *) exec {musl} \"$@\" ;;\nesac\n"
            ),
        )
        .display()
        .to_string();
    for forced in [[("BURI_MUSL", "system")].as_slice(), A_LINKER] {
        let env = [[("CC", cc.as_str())].as_slice(), forced].concat();
        let built = scratch.run_with_env(&["build", "--force", "//cmd/app"], &env);
        // A toolchain whose runtime was built against glibc links no musl
        // program, through this driver or any other.
        if built
            .all()
            .contains("this toolchain's runtime archive was built against glibc")
        {
            built.exits(1);
            return;
        }
        built.ok();
        scratch
            .run_with_env(&["run", "//cmd/app"], &env)
            .ok()
            .says("native");
    }
}

/// A C driver that finds no GCC installation for the musl triple, such as
/// clang 21 on Ubuntu 26.04, still links the program. The build either runs or
/// says why this toolchain can't link for musl, and never fails in the linker.
#[test]
fn a_c_driver_with_no_gcc_for_musl_links_the_program() {
    let real = std::process::Command::new("sh")
        .args(["-c", "command -v \"${CC:-cc}\""])
        .capped_output()
        .unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch
        .write_executable(
            "fake/cc",
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n  *--target=*-musl*) exec {real} \
                 --gcc-toolchain=/nonexistent \"$@\" ;;\nesac\nexec {real} \"$@\"\n"
            ),
        )
        .display()
        .to_string();
    let built = scratch.run_with_env(&["build", "//cmd/app"], &[("CC", &cc)]);
    if built.code != 0 {
        built
            .exits(1)
            .says("error: this toolchain cannot produce a hermetic Linux executable");
        return;
    }
    scratch
        .run_with_env(&["run", "//cmd/app"], &[("CC", &cc)])
        .ok()
        .says("native");
}

/// A C driver some process is still writing can't be started. A build that
/// needs it tries for about half a second, then says why.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_c_driver_still_being_written_is_reported() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch.write_executable("fake/cc", "#!/bin/sh\nexit 0\n");
    // Open for writing for as long as the build runs, so every start is `ETXTBSY`.
    let _writing = std::fs::File::options().append(true).open(&cc).unwrap();
    scratch
        .run_with_env(
            &["build", "//cmd/app"],
            &[
                [("CC", cc.display().to_string().as_str())].as_slice(),
                A_LINKER,
            ]
            .concat(),
        )
        .exits(1)
        .says("Text file busy");
}

/// A glibc C driver that can't be pointed at musl, with no musl driver on
/// `PATH`, links nothing. Unforced, a build that needs it says no musl driver
/// was found either; `BURI_MUSL=baked` says it didn't look for one.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_c_driver_that_cant_target_musl_links_nothing() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch
        .write_executable("fake/cc", "#!/bin/sh\ncase \"$*\" in\n  -dumpmachine) echo x86_64-linux-gnu ;;\n  *) exit 1 ;;\nesac\n")
        .display()
        .to_string();
    let path = scratch.path("fake").display().to_string();
    for (musl, says) in [
        ("", "no musl driver is on PATH either"),
        (
            "baked",
            "`BURI_MUSL=baked` was set, so no musl driver on PATH was tried",
        ),
    ] {
        scratch
            .run_with_env(
                &["build", "//cmd/app"],
                &[
                    [("CC", cc.as_str()), ("PATH", &path), ("BURI_MUSL", musl)].as_slice(),
                    A_LINKER,
                ]
                .concat(),
            )
            .exits(1)
            .says(says);
    }
}

/// A C driver that fails even to say what it targets is not musl's own, so
/// with no musl driver on `PATH` a build that needs it links nothing and says
/// so.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_c_driver_that_cant_say_what_it_targets_links_nothing() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch
        .write_executable("fake/cc", "#!/bin/sh\nexit 1\n")
        .display()
        .to_string();
    let path = scratch.path("fake").display().to_string();
    scratch
        .run_with_env(
            &["build", "//cmd/app"],
            &[
                [("CC", cc.as_str()), ("PATH", &path), ("BURI_MUSL", "")].as_slice(),
                A_LINKER,
            ]
            .concat(),
        )
        .exits(1)
        .says("no musl driver is on PATH either");
}

/// A `buri` whose linker wrote no build id knows itself by the hash of its
/// bytes, remembered under `XDG_CACHE_HOME`. Its builds are cached like any
/// other's, whether the remembered hash is damaged or can't be written.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_buri_without_a_build_id_still_caches() {
    let scratch = repository("        { platform: \"node\" },\n", NODE_MAIN);
    let mut bytes = std::fs::read(buri()).unwrap();
    let note = bytes
        .windows(16)
        .position(|w| w[..4] == [4, 0, 0, 0] && w[8..12] == [3, 0, 0, 0] && &w[12..] == b"GNU\0")
        .expect("buri carries no GNU build id");
    // The build id's kind under another owner's name, `GNX`: the loader doesn't
    // read it, and `buri` no longer finds its id.
    bytes[note + 14] = b'X';
    let copy = scratch.path("bin/buri");
    write_executable(&copy, bytes);
    // Under the coverage gate and the nightly's PGO training, the copy's
    // profiles lack the build id the pooled ones carry, so the two can't share
    // a pooled file: the first of the copy's merges into it leaves it
    // unreadable.
    let profile = std::env::var_os("LLVM_PROFILE_FILE")
        .map(|pool| std::path::Path::new(&pool).with_file_name("%m_no_build_id_%p.profraw"));
    // `None` is no home at all, so nowhere to remember the hash.
    let build = |xdg: Option<&str>| {
        let mut command = std::process::Command::new(&copy);
        if let Some(profile) = &profile {
            command.env("LLVM_PROFILE_FILE", profile);
        }
        match xdg {
            Some(xdg) => command.env("XDG_CACHE_HOME", scratch.path(xdg)),
            None => command.env_remove("XDG_CACHE_HOME").env_remove("HOME"),
        };
        let out = heap_checked(&mut command)
            .current_dir(&scratch.root)
            .args(["build", "--color=never", "//cmd/app"])
            .env("BURI_HOME", scratch.path("home"))
            .capped_output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    assert!(
        !build(Some("xdg")).contains("cached"),
        "the first build was served from the cache"
    );
    assert!(
        build(Some("xdg")).contains("cached"),
        "the second build wasn't served from the cache"
    );
    for damage in [
        "sha256:short".to_string(),
        format!("sha256:{}", "z".repeat(64)),
    ] {
        for record in std::fs::read_dir(scratch.path("xdg/buri/exe-identity"))
            .unwrap()
            .flatten()
        {
            std::fs::write(record.path(), &damage).unwrap();
        }
        assert!(
            build(Some("xdg")).contains("cached"),
            "a record holding {damage} moved the toolchain's identity"
        );
    }
    scratch.write("blocked", "a file where the cache directory goes\n");
    assert!(
        build(Some("blocked")).contains("cached"),
        "an unwritable record moved the toolchain's identity"
    );
    assert!(
        build(None).contains("cached"),
        "a buri with no home has another identity"
    );
}

/// A cargo that logs each call to `$STAND_IN_LOG` and writes
/// `$STAND_IN_ARCHIVE` where `cargo rustc --release` puts the runtime. Without
/// an archive it fails as cargo does offline. With `$STAND_IN_THEIRS`, a build
/// first copies that cross runtime to `$STAND_IN_PUBLISH`, as another build
/// finishing first would.
pub(crate) const STAND_IN_CARGO: &str = r#"#!/bin/sh
echo "$1" >> "$STAND_IN_LOG"
command=$1
while [ $# -gt 0 ]; do
  case "$1" in
    --target) target=$2; shift ;;
    --target-dir) dir=$2; shift ;;
    --features) echo "features=$2" >> "$STAND_IN_LOG"; shift ;;
  esac
  shift
done
if [ -z "$STAND_IN_ARCHIVE" ]; then echo "error: no matching package named \`libc\` found" >&2; exit 101; fi
if [ "$command" = rustc ] && [ -n "$STAND_IN_THEIRS" ]; then cp -R "$STAND_IN_THEIRS" "$STAND_IN_PUBLISH"; fi
mkdir -p "$dir/$target/release/deps" && cp "$STAND_IN_ARCHIVE" "$dir/$target/release/deps/libburi_rt.a"
"#;

/// `CARGO` builds a cross runtime into `BURI_HOME` once and later builds reuse
/// it, until its feature list or a sysroot member is damaged. A cargo that
/// fails is reported with its own words, and leaves nothing in the home.
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
#[test]
fn a_cross_runtime_is_built_once_with_cargo() {
    let archive = crate::harness::sweep::kept::warm_cross_runtime()
        .expect("no warm cross runtime")
        .to_path_buf();
    let scratch = repository(
        "        { platform: \"native\", variant: \"linux-x86_64\" },\n",
        NATIVE_MAIN,
    );
    let cargo = scratch
        .write_executable("fake/cargo", STAND_IN_CARGO)
        .display()
        .to_string();
    let home = scratch.path("home").display().to_string();
    let log = scratch.path("cargo.log").display().to_string();
    let archive = archive.display().to_string();
    let env = [
        ("BURI_HOME", home.as_str()),
        ("CARGO", cargo.as_str()),
        ("STAND_IN_LOG", log.as_str()),
    ];
    scratch
        .run_with_env(&["build", "//cmd/app"], &env)
        .exits(1)
        .says("error: could not cross-build the runtime for x86_64-unknown-linux-musl")
        .says("error: no matching package named `libc` found");
    let left: Vec<_> = std::fs::read_dir(scratch.path("home/cross"))
        .map(|d| d.flatten().collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "a failed cross build left {left:?}");

    // `CARGO_HOME` is the one `CARGO_*` variable the runtime's cargo keeps.
    let cargo_home = scratch.path("cargo-home").display().to_string();
    let env = [
        env[0],
        env[1],
        env[2],
        ("STAND_IN_ARCHIVE", archive.as_str()),
        ("CARGO_HOME", cargo_home.as_str()),
    ];
    let builds = || {
        scratch
            .read("cargo.log")
            .lines()
            .filter(|l| *l == "rustc")
            .count()
    };
    let build = || {
        scratch
            .run_with_env(&["build", "--force", "//cmd/app"], &env)
            .ok();
        let program =
            std::fs::read(scratch.path(".buri/out/native/linux-x86_64/cmd/app/app")).unwrap();
        assert_eq!(
            program.get(..4),
            Some(&b"\x7fELF"[..]),
            "the cross build wrote no ELF program"
        );
    };
    let failed = builds();
    build();
    assert_eq!(
        builds(),
        failed + 1,
        "the first cross build didn't run cargo once"
    );
    build();
    assert_eq!(
        builds(),
        failed + 1,
        "the second cross build ran cargo again"
    );
    let entry = || {
        std::fs::read_dir(scratch.path("home/cross"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_dir())
            .unwrap()
    };
    std::fs::write(entry().join("features"), "another feature\n").unwrap();
    build();
    assert_eq!(builds(), failed + 2, "a damaged feature list was reused");
    std::fs::remove_file(entry().join("musl/lib/crt1.o")).unwrap();
    build();
    assert_eq!(
        builds(),
        failed + 3,
        "a sysroot missing a member was reused"
    );
    // Both rounds of a reproducibility check link against the one runtime.
    scratch
        .run_with_env(&["build", "--check-reproducible", "//cmd/app"], &env)
        .ok();
    assert_eq!(
        builds(),
        failed + 3,
        "a reproducibility check built the cross runtime again"
    );
    // Another build that publishes the runtime while this one builds it wins,
    // and this one links against theirs.
    let ours = entry();
    let theirs = scratch.path("theirs").display().to_string();
    std::fs::rename(&ours, &theirs).unwrap();
    let ours = ours.display().to_string();
    let racing = [
        env[0],
        env[1],
        env[2],
        env[3],
        env[4],
        ("STAND_IN_THEIRS", theirs.as_str()),
        ("STAND_IN_PUBLISH", ours.as_str()),
    ];
    scratch
        .run_with_env(&["build", "--force", "//cmd/app"], &racing)
        .ok();
    assert_eq!(builds(), failed + 4, "the racing build didn't run cargo");
    assert!(
        std::path::Path::new(&ours).join("libburi_rt.a").is_file(),
        "the published runtime is gone"
    );
}

/// A failing native suite runs again from the runner it was linked into. One
/// someone deleted is put back, and the suite still fails the same way.
#[test]
fn a_failing_suite_whose_runner_was_deleted_runs_again() {
    let scratch = Scratch::repo("build-driver-runner");
    scratch.write(
        "lib/one/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/one_test.buri\"]\n        backends: [NATIVE]\n    }\n}\n",
    );
    scratch.write("lib/one/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write(
        "lib/one/test/one_test.buri",
        "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/one\" import { one };\n\n\
         test \"one is two\" {\n    assert.equal(one(), 2);\n}\n",
    );
    scratch
        .run_with_env(&["test", "//lib/one"], &[LINKED])
        .exits(1)
        .says("0 passed, 1 failed");
    let variant = only_entry(&scratch.path(".buri/out/native"));
    std::fs::remove_file(scratch.path(&format!(".buri/out/native/{variant}/test-runner"))).unwrap();
    scratch
        .run_with_env(&["test", "//lib/one"], &[LINKED])
        .exits(1)
        .says("0 passed, 1 failed");
}

/// A link line the driver printed once that no longer links is dropped, and
/// the driver links instead. Here the line names a linker that always fails,
/// and both rounds of a reproducibility check still link.
#[test]
fn a_stale_link_line_falls_back_to_the_driver() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let found = std::process::Command::new("sh")
        .args(["-c", "command -v \"${CC:-cc}\""])
        .capped_output()
        .unwrap();
    let real = String::from_utf8_lossy(&found.stdout).trim().to_string();
    let cc = scratch
        .write_executable(
            "fake/cc",
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"-###\" ]; then\n  \"{real}\" \"$@\" 2>&1 >/dev/null | \
                 sed 's|^ \"[^\"]*\"| \"/usr/bin/false\"|' >&2\n  exit 0\nfi\nexec \"{real}\" \"$@\"\n"
            ),
        )
        .display()
        .to_string();
    scratch
        .run_with_env(
            &["build", "--check-reproducible", "--verbose", "//cmd/app"],
            &[&[("CC", cc.as_str())][..], A_LINKER].concat(),
        )
        .ok()
        .says("//cmd/app is reproducible (");
}

/// The link directory of `//cmd/app`'s native output, under `.buri/link`.
fn link_dir(scratch: &Scratch) -> std::path::PathBuf {
    scratch.path(&format!(
        ".buri/link/{}",
        only_entry(&scratch.path(".buri/link"))
    ))
}

/// Something in the way of the link directory fails the build with the path
/// it couldn't make. Once it's gone the edited program builds and runs.
#[test]
fn a_link_directory_that_cannot_be_written_is_an_error() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    let dir = link_dir(&scratch);
    std::fs::rename(scratch.path(".buri/link"), scratch.path("link-aside")).unwrap();
    scratch.write(".buri/link", "in the way\n");
    scratch.edit("cmd/app/main.buri", "ctx, \"native\"", "ctx, \"edited\"");
    scratch
        .run(&["build", "//cmd/app"])
        .exits(1)
        .says("error: cannot create ")
        .says(&format!("{}: ", dir.file_name().unwrap().to_string_lossy()));
    std::fs::remove_file(scratch.path(".buri/link")).unwrap();
    std::fs::rename(scratch.path("link-aside"), scratch.path(".buri/link")).unwrap();

    scratch.run(&["build", "//cmd/app"]).ok();
    scratch.run(&["run", "//cmd/app"]).ok().says("edited");
}

/// A forced link into a directory it can read but not write to fails with a
/// path inside that directory, rather than linking what the last build left
/// there. Once it's writable again the program builds and runs.
#[test]
fn a_read_only_link_directory_is_an_error() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    let dir = link_dir(&scratch);
    let read_only = restrict(&dir, 0o555);
    let forced = scratch.run(&["build", "--force", "//cmd/app"]);
    drop(read_only);
    forced
        .exits(1)
        .says("error: cannot write ")
        .says(&dir.display().to_string());

    scratch.run(&["build", "--force", "//cmd/app"]).ok();
    scratch.run(&["run", "//cmd/app"]).ok().says("native");
}

/// A C driver that says it linked but wrote no program, where a linker
/// links, is an error naming the file it should have written.
#[test]
fn a_link_that_writes_no_program_is_an_error() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let cc = scratch
        .write_executable(
            "fake/cc",
            "#!/bin/sh\ncase \"$*\" in *--version*) echo \"fake cc 1.0\" ;; esac\nexit 0\n",
        )
        .display()
        .to_string();
    scratch
        .run_with_env(
            &["build", "//cmd/app"],
            &[&[("CC", cc.as_str())][..], A_LINKER].concat(),
        )
        .exits(1)
        .says("error: the link produced no ")
        .says("/artifact: ");
}

/// A cache on another filesystem than the repository: the linked program is
/// copied into it rather than moved, and the next build is served from it.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_cache_on_another_filesystem_keeps_the_program() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let elsewhere =
        std::path::Path::new("/dev/shm").join(format!("buri-cache-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(scratch.path(".buri")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, scratch.path(".buri/cache")).unwrap();
    let first = scratch.run(&["build", "//cmd/app"]);
    let _ = std::fs::remove_dir_all(scratch.path(".buri/out"));
    let second = scratch.run(&["build", "//cmd/app"]);
    let ran = scratch.run(&["run", "//cmd/app"]);
    let _ = std::fs::remove_dir_all(&elsewhere);
    first.ok();
    second.ok().says("cached");
    ran.ok().says("native");
}

/// With no lld on `PATH` the link goes through the system's own linker, and
/// the program runs.
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
#[test]
fn a_mac_without_lld_links_with_the_system_linker() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch
        .run_with_env(&["build", "//cmd/app"], &[("PATH", "/usr/bin:/bin")])
        .ok();
    scratch
        .run_with_env(&["run", "//cmd/app"], &[("PATH", "/usr/bin:/bin")])
        .ok()
        .says("native");
}

/// A linker on `PATH` that can't start is passed over for the next choice,
/// and the program links and runs.
#[test]
fn a_linker_that_does_not_start_is_passed_over() {
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    let first = if cfg!(target_os = "macos") {
        "ld64.lld"
    } else {
        "mold"
    };
    scratch.write_executable(&format!("broken/{first}"), "#!/bin/sh\nkill -ABRT $$\n");
    let path = format!(
        "{}:{}",
        scratch.path("broken").display(),
        std::env::var("PATH").unwrap()
    );
    let env = [("PATH", path.as_str())];
    scratch
        .run_with_env(&["build", "//cmd/app"], &env)
        .ok()
        .silent_about("Abort trap");
    scratch
        .run_with_env(&["run", "//cmd/app"], &env)
        .ok()
        .says("native");
}

/// A built program someone made unexecutable is made executable again by the
/// next build, which has nothing else to do.
#[test]
fn a_program_that_lost_its_execute_bit_gets_it_back() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = repository("        { platform: \"native\" },\n", NATIVE_MAIN);
    scratch.run(&["build", "//cmd/app"]).ok();
    let variant = only_entry(&scratch.path(".buri/out/native"));
    let program = scratch.path(&format!(".buri/out/native/{variant}/cmd/app/app"));
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
    scratch.run(&["build", "//cmd/app"]).ok().says("cached");
    assert_eq!(
        std::fs::metadata(&program).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

/// Three programs, each printing its own name, in a repository of their own.
fn three_programs() -> Scratch {
    let scratch = Scratch::repo("resident-linker");
    for name in ["a", "b", "c"] {
        scratch.write(
            &format!("cmd/{name}/BUILD.buri"),
            "binary {\n    outputs: [\n        { platform: \"native\" },\n    ]\n}\n",
        );
        scratch.write(
            &format!("cmd/{name}/main.buri"),
            &NATIVE_MAIN.replace("\"native\")", &format!("\"{name}\")")),
        );
    }
    scratch
}

/// The name lld links this platform's executables under.
const LLD: &str = if cfg!(target_os = "macos") {
    "ld64.lld"
} else {
    "ld.lld"
};

/// [`LLD`] on `PATH`, failing the test without one.
fn lld_on_path() -> std::path::PathBuf {
    let out = std::process::Command::new("sh")
        .args(["-c", &format!("command -v {LLD}")])
        .capped_output()
        .unwrap();
    if !out.status.success() {
        ci::missing("build::build_driver", &format!("`{LLD}` is not on PATH"));
    }
    std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

/// The resident linker beside `linker`, failing the test without one.
fn resident_beside(linker: &std::path::Path) -> std::path::PathBuf {
    let resident = linker.with_file_name(format!("{LLD}-resident"));
    if !resident.is_file() {
        ci::missing(
            "build::build_driver",
            &format!("no `{LLD}-resident` beside {}", linker.display()),
        );
    }
    resident
}

/// A directory holding only `linker`, as [`LLD`].
fn alone(scratch: &Scratch, linker: &std::path::Path) -> std::path::PathBuf {
    let dir = scratch.path("alone");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(linker, dir.join(LLD)).unwrap();
    dir
}

/// `buri` as a release archive lays it out, under `<name>/`: `bin/buri`, and
/// the empty `libexec/buri/` its linker goes in. The executable and that
/// directory.
fn released(scratch: &Scratch, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let exe = scratch.path(&format!("{name}/bin/buri"));
    let libexec = scratch.path(&format!("{name}/libexec/buri"));
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&libexec).unwrap();
    // The same file, so its profiles under the coverage gate are the pool's own.
    std::fs::hard_link(buri(), &exe).unwrap();
    (exe, libexec)
}

/// Builds the three programs with `exe` on one thread, with `dir` first on
/// `PATH` and lld asked for, checks each prints its name, and returns the
/// `link processes` count, the bytes of each program and what the build said.
fn build_three(
    scratch: &Scratch,
    exe: &std::path::Path,
    dir: &std::path::Path,
) -> (String, Vec<Vec<u8>>, String) {
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let run = scratch.run_as(
        exe,
        &["build", "--force", "//cmd/a", "//cmd/b", "//cmd/c"],
        &[
            ("PATH", &path),
            ("BURI_LINKER", "lld"),
            ("BURI_THREADS", "1"),
            ("BURI_PROFILE", "1"),
        ],
    );
    let report = run.ok().all();
    let count = |work: &str| {
        report
            .lines()
            .find_map(|l| l.strip_prefix(work)?.strip_prefix(' '))
            .unwrap_or_else(|| panic!("no `{work}` in:\n{report}"))
            .trim()
            .to_string()
    };
    assert_eq!(count("links"), "3");
    let variant = only_entry(&scratch.path(".buri/out/native"));
    let bytes = ["a", "b", "c"]
        .iter()
        .map(|name| {
            let app = scratch.path(&format!(".buri/out/native/{variant}/cmd/{name}/{name}"));
            let out = std::process::Command::new(&app).capped_output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{name}\n"));
            std::fs::read(&app).unwrap()
        })
        .collect();
    (count("link processes"), bytes, run.stderr.clone())
}

/// **A build of several programs starts lld once.** With its resident form
/// beside lld, every link goes through one resident linker rather than a
/// linker started per link, and writes the bytes lld alone writes.
#[test]
fn a_build_of_several_programs_starts_lld_once() {
    let linker = lld_on_path();
    let resident = resident_beside(&linker);
    let scratch = three_programs();
    let alone = alone(&scratch, &linker);
    let both = scratch.path("both");
    std::fs::create_dir_all(&both).unwrap();
    std::os::unix::fs::symlink(&linker, both.join(LLD)).unwrap();
    std::os::unix::fs::symlink(&resident, both.join(format!("{LLD}-resident"))).unwrap();

    let buri = std::path::Path::new(buri());
    let (resident_processes, through_resident, _) = build_three(&scratch, buri, &both);
    let (alone_processes, by_itself, _) = build_three(&scratch, buri, &alone);
    assert_eq!(resident_processes, "1");
    assert_eq!(alone_processes, "3");
    assert!(
        through_resident == by_itself,
        "the resident linker wrote other bytes than {LLD}"
    );
}

/// A resident linker that can't start, or exits without answering, leaves each
/// link to lld itself, and every program still links and runs.
#[test]
fn a_resident_linker_that_fails_leaves_the_link_to_lld() {
    let linker = lld_on_path();
    let scratch = three_programs();
    let quits = scratch.path("quits");
    let unrunnable = scratch.path("unrunnable");
    for dir in [&quits, &unrunnable] {
        std::fs::create_dir_all(dir).unwrap();
        std::os::unix::fs::symlink(&linker, dir.join(LLD)).unwrap();
    }
    scratch.write_executable(&format!("quits/{LLD}-resident"), "#!/bin/sh\nexit 0\n");
    scratch.write(&format!("unrunnable/{LLD}-resident"), "not a program\n");

    // Each link starts a resident linker that doesn't answer, then lld.
    let buri = std::path::Path::new(buri());
    assert_eq!(build_three(&scratch, buri, &quits).0, "6");
    assert_eq!(build_three(&scratch, buri, &unrunnable).0, "3");
}

/// **A `buri` from a release archive links through the lld it ships**, started
/// once for the build, ahead of the lld on `PATH`, and writes the bytes lld
/// alone writes.
#[test]
fn a_released_buri_links_through_the_resident_lld_it_ships() {
    let linker = lld_on_path();
    let resident = resident_beside(&linker);
    let scratch = three_programs();
    // First on `PATH`, lld with no resident form beside it: a build that
    // passed the shipped one over would start a linker for each link.
    let alone = alone(&scratch, &linker);
    let (exe, libexec) = released(&scratch, "release");
    std::os::unix::fs::symlink(&linker, libexec.join(LLD)).unwrap();
    std::os::unix::fs::symlink(&resident, libexec.join(format!("{LLD}-resident"))).unwrap();

    let (shipped_processes, shipped, said) = build_three(&scratch, &exe, &alone);
    let (alone_processes, by_itself, _) =
        build_three(&scratch, std::path::Path::new(buri()), &alone);
    assert_eq!(shipped_processes, "1");
    assert_eq!(alone_processes, "3");
    assert!(
        shipped == by_itself,
        "the shipped lld wrote other bytes than {LLD}"
    );
    assert!(!said.contains("warning"), "{said}");
}

/// A shipped lld that doesn't start here is passed over, with a warning, for
/// the lld on `PATH`, and every program still links and runs.
#[test]
fn a_shipped_lld_that_does_not_start_leaves_the_links_to_the_next_linker() {
    let linker = lld_on_path();
    let scratch = three_programs();
    let alone = alone(&scratch, &linker);
    let (exe, libexec) = released(&scratch, "release");
    scratch.write_executable(
        &format!("release/libexec/buri/{LLD}"),
        "#!/bin/sh\nexit 1\n",
    );

    let (processes, _, said) = build_three(&scratch, &exe, &alone);
    assert_eq!(processes, "3");
    let warning =
        "warning: the linker shipped with buri doesn't start here, so links use another one";
    assert_eq!(said.matches(warning).count(), 1, "{said}");
    assert!(
        said.contains(&libexec.join(LLD).display().to_string()),
        "{said}"
    );
}

/// A shipped lld whose resident form is missing, or exits without answering,
/// links each program by itself.
#[test]
fn a_shipped_lld_without_a_working_resident_links_each_program_itself() {
    let linker = lld_on_path();
    let scratch = three_programs();
    let alone = alone(&scratch, &linker);
    let (missing, missing_libexec) = released(&scratch, "missing");
    let (quits, quits_libexec) = released(&scratch, "quits");
    for libexec in [&missing_libexec, &quits_libexec] {
        std::os::unix::fs::symlink(&linker, libexec.join(LLD)).unwrap();
    }
    scratch.write_executable(
        &format!("quits/libexec/buri/{LLD}-resident"),
        "#!/bin/sh\nexit 0\n",
    );

    assert_eq!(build_three(&scratch, &missing, &alone).0, "3");
    // Each link starts a resident linker that doesn't answer, then lld.
    assert_eq!(build_three(&scratch, &quits, &alone).0, "6");
}

/// Two checkouts sharing `cache_directory` reuse each other's build cache,
/// and `buri clean` removes the configured cache directory.
#[test]
fn cache_directory_shares_build_cache_across_checkouts() {
    let shared = Scratch::empty("shared-cache");
    let cache_dir = shared.path("global-cache");
    let repo_buri = format!("cache_directory: \"{}\"\n", cache_dir.display());

    let wt1 = repository("        { platform: \"node\" },\n", NODE_MAIN);
    let wt2 = repository("        { platform: \"node\" },\n", NODE_MAIN);
    wt1.write("REPO.buri", &repo_buri);
    wt2.write("REPO.buri", &repo_buri);

    wt1.run(&["build", "//cmd/app"]).ok();
    assert!(
        cache_dir.exists(),
        "expected build cache at {}",
        cache_dir.display()
    );
    assert!(
        !wt1.path(".buri/cache").exists(),
        "default .buri/cache should stay absent when cache_directory is set"
    );

    // Second checkout hits the shared cache without rebuilding.
    wt2.run(&["build", "//cmd/app"]).ok().says(", cached)");
    assert!(!wt2.path(".buri/cache").exists());

    // `buri clean` removes the configured cache directory.
    wt2.run(&["clean"])
        .ok()
        .says(&cache_dir.display().to_string());
    assert!(!cache_dir.exists());
}

/// `cache_directory` expands a leading `~/` against `HOME`, resolves relative
/// paths from the repository root, and falls back to `.buri/cache` when empty.
#[test]
fn cache_directory_expands_tilde_relative_and_empty_paths() {
    let scratch = repository("        { platform: \"node\" },\n", NODE_MAIN);
    let fake_home = scratch.path("fake-home");
    std::fs::create_dir_all(&fake_home).unwrap();

    // `~/` expands against `HOME`.
    scratch.write("REPO.buri", "cache_directory: \"~/.cache/buri-test\"\n");
    let home_str = fake_home.display().to_string();
    scratch
        .run_with_env(&["build", "//cmd/app"], &[("HOME", home_str.as_str())])
        .ok();
    assert!(fake_home.join(".cache/buri-test").exists());
    assert!(!scratch.path(".buri/cache").exists());

    // Relative paths resolve from the repository root.
    scratch.write("REPO.buri", "cache_directory: \"custom-cache\"\n");
    scratch.run(&["build", "//cmd/app"]).ok();
    assert!(scratch.path("custom-cache").exists());

    // Empty string falls back to `.buri/cache`.
    scratch.write("REPO.buri", "cache_directory: \"\"\n");
    scratch.run(&["build", "//cmd/app"]).ok();
    assert!(scratch.path(".buri/cache").exists());
}

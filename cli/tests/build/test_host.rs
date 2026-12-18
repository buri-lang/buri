//! Debug suites on macOS arm64 load into the test host rather than linking a
//! runner. Where the host can't be had, they link runners as before and pass
//! the same, and `--verbose` and `--explain` say why. An image the host can't
//! load is a runner that didn't start.
//!
//! The host is linked by the C driver `CC` names, so a driver that spoils it
//! after linking stands for each way a host can be unusable.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use crate::harness::hang::{Capped, CappedChild};
use crate::harness::*;
use crate::held::Held;

/// The line `--verbose` and `--explain` print when suites linked runners.
const LINKED_LINE: &str = "test runners were linked rather than loaded into the test host: ";

/// `//lib/a`, whose two tests pass.
fn suite(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    scratch.write(
        "lib/a/test/a.buri",
        "from \"//lib/a\" import { one };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"first\" { assert.equal(one(), 1); }\n\
         test \"second\" { assert.equal(one() + one(), 2); }\n",
    );
    scratch
}

/// A C driver that links as the real one does, then runs `spoil` in the
/// directory it linked the host in, with the real driver as `$real`.
fn spoiling_driver(scratch: &Scratch, spoil: &str) -> String {
    let real_cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let driver = scratch.write_executable(
        "spoiling-cc",
        &format!(
            "#!/bin/sh\n\
             case \" $* \" in *\" -o test-host \"*) host=1 ;; *) host=0 ;; esac\n\
             real='{real_cc}'\n\
             \"$real\" \"$@\" || exit $?\n\
             if [ $host = 1 ]; then {spoil}; fi\n"
        ),
    );
    driver.display().to_string()
}

/// A spoil that puts the C program `source` where the host was.
fn host_from(source: &str) -> String {
    format!("cat > spoilt.c <<'EOF'\n{source}\nEOF\n\"$real\" spoilt.c -o spoilt && mv spoilt test-host")
}

/// `buri test //lib/a` in `scratch` under the home `home`, passing both tests.
fn passes(scratch: &Scratch, args: &[&str], env: &[(&str, &str)]) -> Run {
    let args: Vec<&str> = ["test", "//lib/a"].iter().chain(args).copied().collect();
    let run = scratch.run_with_env(&args, env);
    run.ok();
    assert_eq!(run.tests_passed(), 2, "{}", indent(&run.all()));
    run
}

/// Each way a host can be unusable: the suite links a runner and passes, the
/// run says why only when asked, and a second run in the same home does too.
#[test]
fn a_test_host_that_cannot_be_used_leaves_suites_linking_runners() {
    let cases = [
        (
            "didn't link",
            String::from("echo 'ld: warning: an object built for a newer macOS' >&2; echo 'ld: no test host today' >&2; exit 1"),
            "the test host didn't link: ld: no test host today",
        ),
        ("isn't a program", String::from("printf 'not a program' > test-host"), "not a 64-bit Mach-O file"),
        ("can't be started", String::from("chmod -x test-host"), "the test host can't be started: "),
        // As macOS kills an unsigned one, where it checks signatures.
        (
            "is killed as it starts",
            host_from("#include <signal.h>\n#include <unistd.h>\nint main(void) { kill(getpid(), SIGKILL); }"),
            "the test host's probe was killed by SIGKILL",
        ),
        // As a hardened one does, where macOS enforces it.
        (
            "can't write code",
            host_from("#include <stdio.h>\nint main(void) { fputs(\"buri test host: cannot map code memory\", stderr); return 96; }"),
            "buri test host: cannot map code memory",
        ),
    ];
    for (name, spoil, why) in cases {
        let scratch = suite(&format!("test-host-{}", name.replace(['\'', ' '], "-")));
        let cc = spoiling_driver(&scratch, &spoil);
        let home = scratch.path("home").display().to_string();
        let env = [("CC", cc.as_str()), ("BURI_HOME", home.as_str())];
        for flag in ["--verbose", "--explain"] {
            let _ = std::fs::remove_dir_all(scratch.path(".buri"));
            let said = passes(&scratch, &[flag], &env).stdout;
            let line = said.lines().find(|l| l.starts_with(LINKED_LINE));
            assert!(
                line.is_some_and(|l| l.contains(why)),
                "a host that {name} wasn't reported as {why:?} under {flag}:\n{}",
                indent(&said)
            );
        }
        let _ = std::fs::remove_dir_all(scratch.path(".buri"));
        passes(&scratch, &[], &env).silent_about(LINKED_LINE);
    }
}

/// With no home to keep the host in, suites link runners.
#[test]
fn a_run_with_no_home_links_runners() {
    let scratch = suite("test-host-homeless");
    let out = buri_command()
        .current_dir(&scratch.root)
        .args(["test", "--color=never", "--verbose", "//lib/a"])
        .env_remove("HOME")
        .env_remove("BURI_HOME")
        .capped_output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}{}",
        said,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains("2 passed"), "{said}");
    assert!(
        said.contains(&format!(
            "{LINKED_LINE}there is no home directory to keep it in"
        )),
        "a homeless run didn't say why it linked:\n{said}"
    );
}

/// A host someone deleted from the home leaves suites linking runners.
#[test]
fn a_test_host_deleted_from_its_home_leaves_suites_linking_runners() {
    let scratch = suite("test-host-deleted");
    let home = scratch.path("home");
    let env = [("BURI_HOME", home.to_str().unwrap())];
    passes(&scratch, &["--verbose"], &env).silent_about(LINKED_LINE);
    for host in std::fs::read_dir(home.join("test-host")).unwrap().flatten() {
        std::fs::remove_file(host.path().join("test-host")).unwrap();
    }
    std::fs::remove_dir_all(scratch.path(".buri")).unwrap();
    passes(&scratch, &["--verbose"], &env)
        .says(LINKED_LINE)
        .says("is incomplete");
}

/// Two runs that link the host at once both load into one of them.
#[test]
fn two_runs_linking_the_test_host_at_once_both_load() {
    let first = suite("test-host-first");
    let second = suite("test-host-second");
    let home = first.path("home").display().to_string();
    let held = Held::new("test-host-placing");
    held.hold("test-host", 1);
    let mut one = held.start_with_env(
        &first,
        &["test", "//lib/a", "--verbose"],
        &[("BURI_HOME", &home)],
    );
    let placing = held.reached("test-host", 1);
    passes(&second, &["--verbose"], &[("BURI_HOME", &home)]).silent_about(LINKED_LINE);
    placing.go();
    assert!(one.capped_wait().unwrap().success(), "{}", held.printed());
    let said = held.printed();
    assert!(
        said.contains("2 passed") && !said.contains(LINKED_LINE),
        "{said}"
    );
}

/// An image the host can't load is reported once, as a runner that didn't
/// start, and no test in it passes.
#[test]
fn an_image_the_test_host_cannot_load_is_reported_once() {
    let scratch = suite("test-host-unreadable-image");
    passes(&scratch, &[], &[]);
    // Every image in the cache made one of a format no host reads, at the
    // same length, so the cache still hands it out.
    let mut spoiled = 0;
    for entry in walk(&scratch.path(".buri/cache")) {
        let mut bytes = std::fs::read(&entry).unwrap();
        if bytes.starts_with(b"BURIIMG\0") {
            bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
            std::fs::write(&entry, &bytes).unwrap();
            spoiled += 1;
        }
    }
    assert_eq!(spoiled, 1, "the cache held {spoiled} images");
    // A golden is in the verdict's key and not in the build's, so the suite
    // runs again from the image it has.
    scratch.write("lib/a/test/__snapshots__/unused.png", "not a picture\n");
    let run = scratch.run(&["test", "//lib/a"]);
    run.exits(1)
        .says("could not start")
        .says("buri test host: the image is format 4294967295");
    assert_eq!(
        run.all().matches("buri test host:").count(),
        1,
        "{}",
        indent(&run.all())
    );
    assert_eq!(run.tests_passed(), 0, "{}", indent(&run.all()));
}

/// A damaged object the cache hands out, with no tag to show the damage, as a
/// filesystem without extended attributes leaves every entry: the host can't
/// load it, the runner can't link it, and the error says where to look.
#[test]
fn a_damaged_object_in_the_cache_is_a_link_error() {
    let scratch = suite("test-host-damaged-object");
    passes(&scratch, &[], &[]);
    let mut spoiled = 0;
    for entry in walk(&scratch.path(".buri/cache")) {
        let mut bytes = std::fs::read(&entry).unwrap();
        if bytes.starts_with(b"BURIIMG\0") {
            std::fs::remove_file(&entry).unwrap();
        } else if bytes.starts_with(&0xfeed_facf_u32.to_le_bytes()) && bytes[12] == 1 {
            // An executable's file type, in an object.
            bytes[12] = 2;
            std::fs::remove_file(&entry).unwrap();
            std::fs::write(&entry, &bytes).unwrap();
            spoiled += 1;
        }
    }
    assert!(spoiled > 0, "the cache held no objects");
    scratch.write("lib/a/test/__snapshots__/unused.png", "not a picture\n");
    scratch
        .run(&["test", "//lib/a"])
        .exits(1)
        .says("error: the link failed")
        .says(
            "the test host couldn't load these objects either (an object isn't one stencil \
             writes), so the cache may hold a damaged one: `buri clean` empties it",
        )
        .silent_about("internal compiler error");
    scratch.run(&["clean"]).ok();
    passes(&scratch, &[], &[]);
}

/// `//lib/a` with `test` as its test source, built and run with
/// `BURI_PROFILE=1` in a home of its own, its one test passing.
fn profiled_suite(name: &str, test: &str) -> (Scratch, Run) {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    scratch.write("lib/a/test/a.buri", test);
    let home = scratch.path("home").display().to_string();
    let run = scratch.run_with_env(
        &["test", "//lib/a"],
        &[("BURI_PROFILE", "1"), ("BURI_HOME", home.as_str())],
    );
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    (scratch, run)
}

/// What the profile counted as `name`.
fn profiled(run: &Run, name: &str) -> u64 {
    let prefix = format!("{name} ");
    run.stderr
        .lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("the profile has no `{name}` count:\n{}", indent(&run.all())))
}

/// A test that makes `calls` calls into the runtime, each allocating a list.
fn allocating(calls: usize) -> String {
    let body: String = (0..calls)
        .map(|i| format!("    let l{i} = [n, {i}];\n    let total = total + l{i}.length();\n"))
        .collect();
    format!(
        "from \"core/testing/assert\" import * as assert;\n\n\
         fn body(n: Int): Int {{\n    let total = 0;\n{body}    total\n}}\n\n\
         test \"calls\" {{ assert.isTrue(body(1) >= 0); }}\n"
    )
}

/// **The host does one step for each runtime function an image calls, not one
/// for each call.** Each call branched to the host through a fixup of its own,
/// so the host patched every call before its first test, in every process.
/// Now each call goes to its function's stub, which the host fills once.
#[test]
fn the_test_host_fills_one_stub_a_runtime_function_however_often_it_is_called() {
    let (_, few) = profiled_suite("test-host-few-calls", &allocating(1));
    let (_, many) = profiled_suite("test-host-many-calls", &allocating(200));
    let (few, many) = (
        profiled(&few, "image fixups"),
        profiled(&many, "image fixups"),
    );
    assert!(
        many < few + 20,
        "200 calls into the runtime made {many} image fixups where 1 made {few}"
    );
}

/// The one image under `scratch`'s cache, and the host in its home that loads
/// it.
fn image_and_host(scratch: &Scratch) -> (std::path::PathBuf, std::path::PathBuf) {
    let images: Vec<_> = walk(&scratch.path(".buri/cache"))
        .into_iter()
        .filter(|p| std::fs::read(p).is_ok_and(|b| b.starts_with(b"BURIIMG\0")))
        .collect();
    let [image] = &images[..] else {
        panic!("the cache held {} images", images.len());
    };
    let host = walk(&scratch.path("home"))
        .into_iter()
        .find(|p| p.file_name().is_some_and(|n| n == "test-host"))
        .expect("the home holds a test host");
    (image.clone(), host)
}

/// The fewest instructions the host takes to load `image` and stop before
/// its first test, or `None` where nothing counts them.
fn load_instructions((image, host): &(std::path::PathBuf, std::path::PathBuf)) -> Option<u64> {
    use crate::harness::counted::{self, counted_output};
    counted::fewest(|| {
        let (out, count) = counted_output(
            std::process::Command::new(host)
                .env("BURI_TEST_IMAGE", image)
                .env("BURI_TEST_FROM", "1000000"),
        );
        assert!(
            out.status.success(),
            "the host didn't load {}: {}",
            image.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        ((), count)
    })
    .1
}

/// A test over a constant list of `n` strings, each an address the host
/// fixes.
fn words(n: usize) -> String {
    let words: String = (0..n)
        .map(|i| format!("    \"word number {i} in a long list\",\n"))
        .collect();
    format!(
        "from \"core/testing/assert\" import * as assert;\n\n\
         let WORDS: [Str] = [\n{words}];\n\n\
         test \"words\" {{ assert.isTrue(WORDS.length() > 0); }}\n"
    )
}

/// **Loading an image costs the host a few instructions for each address it
/// fixes.** Each fixup was a record read field by field into a list, about
/// 250 instructions, after the whole image was read into the heap to be
/// copied again. Now the host adds to each address from a list it reads in
/// place, and maps the constants from the file. Copying the code still costs
/// about an instruction a byte, most of it the kernel's for each new page.
#[test]
fn loading_an_image_costs_a_few_instructions_an_address() {
    let (few, _) = profiled_suite("test-host-few-addresses", &words(1));
    let (many, run) = profiled_suite("test-host-many-addresses", &words(4000));
    let fixups = profiled(&run, "image fixups");
    let (few, many) = (image_and_host(&few), image_and_host(&many));
    let bytes = std::fs::metadata(&many.0).unwrap().len();
    let (Some(few), Some(many)) = (load_instructions(&few), load_instructions(&many)) else {
        return;
    };
    let extra = many.saturating_sub(few);
    assert!(
        extra < 50 * fixups + 3 * bytes / 2,
        "{fixups} image fixups in {bytes} bytes took {extra} more instructions to load"
    );
}

/// Every file under `dir`.
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

//! The build cache removes what no build has used for days: once a day, a
//! build that ends sweeps out every entry unused for four, and keeps the rest,
//! even while another build is using them.
use crate::harness::hang::CappedChild as _;
use crate::harness::*;
use crate::held::Held;

const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// This machine's `variant` for a native output.
fn host_variant() -> String {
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
    format!("{os}-{arch}")
}

/// A native program over `//lib/shared` that prints `scaled(n)`.
fn program(n: i64) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/shared\" import {{ scaled }};\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{scaled({n})}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// `//cmd/a` and `//cmd/b`, both over `//lib/shared`, built once.
fn built(name: &str) -> Option<Scratch> {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::cache_cleanup", &why);
        return None;
    }
    let scratch = Scratch::repo(name);
    let binary = format!(
        "binary {{\n  dependencies: [\"//lib/shared\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
        host_variant()
    );
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/shared/lib.buri",
        "fn step(x: Int): Int {\n    if (x <= 0) { 0 } else { 3 + step(x - 1) }\n}\n\n\
         export fn scaled(x: Int): Int {\n    step(x)\n}\n",
    );
    for (package, n) in [("a", 1), ("b", 2)] {
        scratch.write(&format!("cmd/{package}/BUILD.buri"), &binary);
        scratch.write(&format!("cmd/{package}/main.buri"), &program(n));
    }
    scratch.run(&["build", "//cmd/a", "//cmd/b"]).ok();
    Some(scratch)
}

/// What the program at `//cmd/<package>` prints, as its last build left it.
fn printed(scratch: &Scratch, package: &str) -> String {
    let binary = scratch.path(&format!(
        ".buri/out/native/{}/cmd/{package}/{package}",
        host_variant()
    ));
    let ran = std::process::Command::new(&binary)
        .output()
        .unwrap_or_else(|e| panic!("{}: {e}", binary.display()));
    String::from_utf8_lossy(&ran.stdout).into_owned()
}

/// Every file under `.buri/cache`, the markers beside the entries included.
fn cache_files(scratch: &Scratch) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&scratch.path(".buri/cache"), &mut out);
    out
}

/// The bytes `.buri/cache` holds.
fn cache_bytes(scratch: &Scratch) -> u64 {
    cache_files(scratch)
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

/// Sets every file under `.buri/cache` as last read and written `age` ago, as
/// days of not building leave them.
fn age_cache(scratch: &Scratch, age: std::time::Duration) {
    let then = std::time::SystemTime::now() - age;
    let times = std::fs::FileTimes::new()
        .set_accessed(then)
        .set_modified(then);
    for path in cache_files(scratch) {
        std::fs::File::open(&path)
            .and_then(|f| f.set_times(times))
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }
}

/// A profiled `buri <args>`: what it printed, and its counts.
fn counted(scratch: &Scratch, args: &[&str]) -> (Run, std::collections::HashMap<String, u64>) {
    let run = scratch.run_with_env(args, &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")]);
    run.ok();
    let counts = counts_in(&run.all());
    (run, counts)
}

fn counts_in(text: &str) -> std::collections::HashMap<String, u64> {
    text.lines()
        .filter_map(|l| {
            let (name, n) = l.trim().rsplit_once(' ')?;
            Some((name.to_string(), n.parse().ok()?))
        })
        .collect()
}

fn count(counts: &std::collections::HashMap<String, u64>, name: &str) -> u64 {
    *counts
        .get(name)
        .unwrap_or_else(|| panic!("no `{name}` in {counts:?}"))
}

/// **Entries no build has used for days are removed.** Every entry of a built
/// repository is left unused for ten days, and so is the cache itself.
/// The next build prints what it always does, and leaves the cache smaller. The
/// build after an edit compiles again what was removed, and runs right.
#[test]
fn entries_unused_for_days_are_removed() {
    let Some(scratch) = built("cache-cleanup-removed") else {
        return;
    };
    let quiet = scratch.run(&["build", "//cmd/a"]);
    quiet.ok();
    let before = cache_bytes(&scratch);
    age_cache(&scratch, 10 * DAY);
    let (swept, counts) = counted(&scratch, &["build", "//cmd/a"]);
    assert!(count(&counts, "cache entries removed") > 0, "{counts:?}");
    let after = cache_bytes(&scratch);
    assert!(
        after < before,
        "the cache held {before} bytes and then {after}"
    );
    assert_eq!(
        swept.stdout, quiet.stdout,
        "a build that sweeps prints what any other does"
    );
    scratch.write("cmd/a/main.buri", &format!("// edited\n{}", program(1)));
    let (_, again) = counted(&scratch, &["build", "//cmd/a"]);
    assert!(count(&again, "objects compiled") > 1, "{again:?}");
    assert_eq!(printed(&scratch, "a"), "3\n");
}

/// **Entries used three days ago survive a sweep.** The entries are left
/// unused for three days, and so is the cache. The next build sweeps and
/// removes nothing, and an edit to `//cmd/b` restores every object it shares
/// with `//cmd/a`.
#[test]
fn entries_used_three_days_ago_survive() {
    let Some(scratch) = built("cache-cleanup-recent") else {
        return;
    };
    age_cache(&scratch, 3 * DAY);
    let (_, counts) = counted(&scratch, &["build", "//cmd/a"]);
    assert_eq!(count(&counts, "cache entries removed"), 0, "{counts:?}");
    scratch.write("cmd/b/main.buri", &program(4));
    let (_, again) = counted(&scratch, &["build", "//cmd/b"]);
    assert_eq!(count(&again, "objects compiled"), 1, "{again:?}");
    assert_eq!(printed(&scratch, "b"), "12\n");
}

/// **What the sweeping build itself uses survives its sweep.** Every entry is
/// left unused for ten days. An edit to `//cmd/b` restores what it shares with
/// `//cmd/a`, and the sweep at the end of that build keeps it: an edit to
/// `//cmd/a` then compiles only its own object.
#[test]
fn entries_the_sweeping_build_used_survive() {
    let Some(scratch) = built("cache-cleanup-own") else {
        return;
    };
    age_cache(&scratch, 10 * DAY);
    scratch.write("cmd/b/main.buri", &program(4));
    let (_, counts) = counted(&scratch, &["build", "//cmd/b"]);
    assert!(count(&counts, "cache entries removed") > 0, "{counts:?}");
    assert_eq!(count(&counts, "objects compiled"), 1, "{counts:?}");
    assert_eq!(printed(&scratch, "b"), "12\n");
    scratch.write("cmd/a/main.buri", &program(5));
    let (_, again) = counted(&scratch, &["build", "//cmd/a"]);
    assert_eq!(count(&again, "objects compiled"), 1, "{again:?}");
    assert_eq!(printed(&scratch, "a"), "15\n");
}

/// **A build that runs while another sweeps keeps what it uses.** Every entry
/// is left unused for ten days. A build of `//cmd/a` lists what it will remove
/// and is held there. Meanwhile an edited `//cmd/b` builds, restoring what it
/// shares with `//cmd/a`, and runs right. The sweep then goes on and removes
/// the rest, but not those: an edit to `//cmd/b` compiles only its own object.
#[test]
fn a_build_during_a_sweep_keeps_what_it_uses() {
    let Some(scratch) = built("cache-cleanup-during") else {
        return;
    };
    age_cache(&scratch, 10 * DAY);
    let held = Held::new("cache-cleanup-during");
    held.hold("cache-swept", 1);
    let mut sweeping = held.start_with_env(
        &scratch,
        &["build", "//cmd/a"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    held.at("cache-swept", 1, || {
        scratch.write("cmd/b/main.buri", &program(4));
        let (_, during) = counted(&scratch, &["build", "//cmd/b"]);
        assert_eq!(count(&during, "objects compiled"), 1, "{during:?}");
        assert_eq!(printed(&scratch, "b"), "12\n");
    });
    let status = sweeping.capped_wait().unwrap();
    assert!(status.success(), "{status}\n{}", held.printed());
    let swept = counts_in(&held.printed());
    assert!(count(&swept, "cache entries removed") > 0, "{swept:?}");
    scratch.write("cmd/b/main.buri", &program(6));
    let (_, after) = counted(&scratch, &["build", "//cmd/b"]);
    assert_eq!(count(&after, "objects compiled"), 1, "{after:?}");
    assert_eq!(printed(&scratch, "b"), "18\n");
}

/// **A build that finds an entry swept away under it makes it again.** Every
/// entry is left unused for ten days. An edited `//cmd/b` starts to build and
/// is held as it marks the first old entry it uses. Meanwhile a build of
/// `//cmd/a` sweeps the cache. `//cmd/b` then goes on, compiles again what
/// was removed, and runs right.
#[test]
fn a_build_that_finds_an_entry_swept_under_it_makes_it_again() {
    let Some(scratch) = built("cache-cleanup-under") else {
        return;
    };
    age_cache(&scratch, 10 * DAY);
    scratch.write("cmd/b/main.buri", &program(4));
    let held = Held::new("cache-cleanup-under");
    held.hold("cache-marking", 1);
    let mut marking = held.start_with_env(
        &scratch,
        &["build", "//cmd/b"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    held.at("cache-marking", 1, || {
        let (_, sweep) = counted(&scratch, &["build", "//cmd/a"]);
        assert!(count(&sweep, "cache entries removed") > 0, "{sweep:?}");
    });
    let status = marking.capped_wait().unwrap();
    assert!(status.success(), "{status}\n{}", held.printed());
    let built = counts_in(&held.printed());
    assert!(count(&built, "objects compiled") > 1, "{built:?}");
    assert_eq!(printed(&scratch, "b"), "12\n");
}

/// **A cache whose lock can't be opened is never swept.** Every entry is left
/// unused for ten days, and the marker the cache locks made unreadable. The next
/// build removes nothing, and an edit to `//cmd/b` restores every object it
/// shares with `//cmd/a`.
#[test]
fn a_cache_whose_lock_cant_be_opened_is_never_swept() {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(scratch) = built("cache-cleanup-unlocked") else {
        return;
    };
    age_cache(&scratch, 10 * DAY);
    let lock = scratch.path(".buri/cache/.toolchain");
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, counts) = counted(&scratch, &["build", "//cmd/a"]);
    assert_eq!(count(&counts, "cache entries removed"), 0, "{counts:?}");
    scratch.write("cmd/b/main.buri", &program(4));
    let (_, again) = counted(&scratch, &["build", "//cmd/b"]);
    assert_eq!(count(&again, "objects compiled"), 1, "{again:?}");
    assert_eq!(printed(&scratch, "b"), "12\n");
}

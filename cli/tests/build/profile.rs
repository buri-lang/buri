//! `BURI_PROFILE=1`: one run says where its work went, by phase.
use crate::harness::*;

fn repo() -> Scratch {
    let scratch = Scratch::repo("profile");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn answer(): I64 { 42 }\n");
    scratch.write(
        "lib/a/test/a.buri",
        "from \"//lib/a\" import { answer };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"a answers\" {\n  assert.equal(answer(), 42);\n}\n",
    );
    scratch
}

/// A native `buri test` passes through every phase, and the report names each.
#[test]
fn a_profiled_test_run_names_every_phase_it_went_through() {
    let scratch = repo();
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok().says("buri profile");
    for phase in [
        "lex+parse",
        "check",
        "monomorphize",
        "middle",
        "emit",
        "link",
        "run",
        "all phases",
    ] {
        run.says(&format!("\n  {phase} "));
    }
    assert_eq!(
        run.tests_passed(),
        1,
        "the suite did not run:\n{}",
        indent(&run.all())
    );
}

/// **A one-test run reads a few hundred of the stencil library's twenty-five
/// thousand stencils.** The library is read in place, so a run pays for the
/// stencils it emits and nothing for the rest.
#[test]
fn a_one_test_run_reads_only_the_stencils_it_emits() {
    let run = repo().run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    let read = work_count(&run.all(), "stencils read").unwrap_or_default();
    assert!(
        (1.0..1_000.0).contains(&read),
        "a one-test run read {read} stencils:\n{}",
        indent(&run.all())
    );
}

/// **A phase that waited for no child reads `-` for child instructions**,
/// rather than a 0 that reads as a child that ran none. Only macOS counts
/// children at all.
#[test]
fn a_phase_that_waited_for_no_child_counts_no_child_instructions() {
    let scratch = repo();
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    let report = run.all();
    if !report.contains("child instructions") {
        return;
    }
    let row = report
        .lines()
        .find(|l| l.trim_start().starts_with("check "))
        .unwrap_or_else(|| panic!("no `check` row in\n{}", indent(&report)));
    let words: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(
        words[words.len() - 3..],
        ["-", "0.000", "s"],
        "{}",
        indent(&report)
    );
}

/// **The whole process's instructions read in billions, as `B`.** Only macOS
/// counts the whole process.
#[test]
fn a_profiled_run_counts_the_process_in_billions() {
    let scratch = repo();
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    let report = run.all();
    let Some(line) = report.lines().find(|l| l.starts_with("process: ")) else {
        assert_ne!(
            std::env::consts::OS,
            "macos",
            "no process line in\n{}",
            indent(&report)
        );
        return;
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    assert!(
        words[1].parse::<f64>().is_ok() && words[2..4] == ["B", "instructions,"],
        "{line}"
    );
}

#[test]
fn an_unprofiled_run_prints_no_profile() {
    let scratch = repo();
    scratch
        .run(&["test", "//..."])
        .ok()
        .silent_about("buri profile")
        .silent_about("suites built");
    scratch
        .run_with_env(&["test", "//..."], &[("BURI_PROFILE", "0")])
        .ok()
        .silent_about("buri profile");
}

/// **A toolchain built with `--features alloc-counter` counts each phase's
/// allocations**, in a column of its own, and one built without it has no such
/// column. The coverage job's release `buri` is the first kind and the suite's
/// the second.
#[test]
fn an_allocation_counting_toolchain_reports_its_allocations() {
    let scratch = repo();
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok().says("buri profile");
    let report = run.all();
    let header = report
        .lines()
        .find(|l| l.starts_with("buri profile"))
        .unwrap();
    if !cfg!(feature = "alloc-counter") {
        assert!(!header.contains("allocations"), "{}", indent(&report));
        return;
    }
    assert!(header.contains("allocations"), "{}", indent(&report));
    for phase in ["check", "all phases"] {
        let row = report
            .lines()
            .find(|l| l.trim_start().starts_with(&format!("{phase} ")))
            .unwrap();
        // After the name: instructions (`-` or `<n> M`), cpu `<n> s`, busy
        // `<n> s`, then the allocations.
        let words: Vec<&str> = row[row.find(phase).unwrap() + phase.len()..]
            .split_whitespace()
            .collect();
        let busy = words.iter().enumerate().filter(|(_, w)| **w == "s").nth(1);
        let allocations: u64 = words[busy.unwrap().0 + 1].parse().unwrap();
        assert!(
            allocations > 0,
            "{phase} allocated nothing:\n{}",
            indent(&report)
        );
    }
}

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

/// A repository with one binary for `platform`, `native` or `node`, whose
/// source is `items` and a `main` running `body`.
fn large_shape(platform: &str, items: &str, body: &str) -> Scratch {
    let scratch = Scratch::repo("profile-large-shape");
    let output = match platform {
        "native" => format!(
            "{{ platform: \"native\", variant: \"{}\" }}",
            host_variant()
        ),
        _ => format!("{{ platform: \"{platform}\" }}"),
    };
    let host = if platform == "native" {
        "NativeHost"
    } else {
        "NodeHost"
    };
    scratch.write(
        "app/BUILD.buri",
        &format!("binary {{\n    outputs: [\n        {output},\n    ]\n}}\n"),
    );
    scratch.write(
        "app/main.buri",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
             from \"{platform}\" import {{ {host} }};\n\
             from \"core/io\" import * as io;\n\n{items}\n\
             export fn main(host: {host}): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n{body}    .Ok(())\n}}\n"
        ),
    );
    scratch
}

/// `buri build` of [`large_shape`]. Answers the profile's count of `work`, a
/// line `<work> <n>`, which no load can move.
fn counted_work(platform: &str, items: &str, body: &str, work: &str) -> Option<f64> {
    work_count(&counted(platform, items, body), work)
}

/// The `BURI_PROFILE=1` report of a `buri build` of [`large_shape`], on one
/// thread.
fn counted(platform: &str, items: &str, body: &str) -> String {
    let run = large_shape(platform, items, body).run_with_env(
        &["build", "//app"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    run.all()
}

/// [`grows_linearly`] for each of `works`, off one build of each size of
/// `shape`'s program.
fn each_grows_linearly(
    what: &str,
    works: &[&str],
    platform: &str,
    shape: impl Fn(usize) -> (String, String),
    n: usize,
) {
    let report = |n| {
        let (items, body) = shape(n);
        counted(platform, &items, &body)
    };
    let (small, large) = (report(n), report(2 * n));
    for work in works {
        let count = |m| work_count(if m == n { &small } else { &large }, work);
        grows_linearly(&format!("{what}, {work}"), count, n);
    }
}

/// **Only an object's cache entry is tagged with a hash of its bytes.** The
/// test image, a hundred megabytes in a real repository, is read back only
/// for its length, so a test run hashes no more than its objects to store
/// them.
#[test]
fn a_test_run_hashes_only_its_objects_into_their_cache_tags() {
    let run = repo().run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    let report = run.all();
    let hashed = work_count(&report, "cache entries hashed");
    let stored = work_count(&report, "cache entries stored");
    assert_eq!(
        hashed,
        work_count(&report, "objects compiled"),
        "{}",
        indent(&report)
    );
    assert!(stored > hashed, "{}", indent(&report));
}

/// The count on a `BURI_PROFILE=1` report's `<work> <n>` line.
fn work_count(report: &str, work: &str) -> Option<f64> {
    let count = report
        .lines()
        .find_map(|l| l.strip_prefix(work)?.strip_prefix(' '));
    let count = count.unwrap_or_else(|| panic!("no `{work}` in:\n{}", indent(report)));
    Some(count.trim().parse::<f64>().unwrap())
}

/// **A build on one thread writes the binary a build on every core does.**
/// `BURI_THREADS=1` is how [`counted`] builds on one thread.
#[test]
fn a_build_on_one_thread_writes_the_same_binary() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_lambdas(50);
    let scratch = large_shape("native", &items, &body);
    let built = |env: &[(&str, &str)]| {
        scratch
            .run_with_env(&["build", "//app", "--force"], env)
            .ok();
        std::fs::read(scratch.path(&format!(".buri/out/native/{}/app/app", host_variant())))
            .unwrap()
    };
    let (every_core, one_thread) = (built(&[]), built(&[("BURI_THREADS", "1")]));
    assert!(!every_core.is_empty());
    assert!(
        every_core == one_thread,
        "one thread built a different binary from every core"
    );
}

/// `n` structs deriving `Equal` and `Hash`, each with a function that maps and
/// compares a list of it: a few source lines that monomorphize into many
/// functions to lower and key.
fn many_instantiated_types(n: usize) -> (String, String) {
    let items: String = (0..n)
        .map(|i| {
            format!(
                "struct S{i}(Int, Str);\n\nderive Equal, Hash for S{i};\n\n\
                 fn g{i}<C: Allocator>(ctx: C, k: Int): Int {{\n    \
                 let xs = [S{i}(k, \"a\"), S{i}(k + {i}, \"b\")];\n    \
                 let ys = xs.map(ctx, fn(s) => s);\n    \
                 if (ys == xs) {{ ys.length() }} else {{ 0 }}\n}}\n\n"
            )
        })
        .collect();
    let calls: Vec<String> = (0..n).map(|i| format!("g{i}(ctx, k)")).collect();
    let body = format!(
        "    let k = 3;\n    let _ = io.println(ctx, \"${{{}}}\").ignore();\n",
        calls.join(" + ")
    );
    (items, body)
}

/// Each phase's instructions, in millions, off a `BURI_PROFILE=1` report, by
/// the phase's name: `None` where the platform has no per-thread counter.
fn phase_table(report: &str) -> Option<std::collections::HashMap<String, f64>> {
    let mut table = std::collections::HashMap::new();
    let header = report.lines().position(|l| l.starts_with("buri profile"))?;
    for line in report.lines().skip(header + 1) {
        let Some(row) = line.strip_prefix("  ") else {
            break;
        };
        let at = row.find(|c: char| c.is_ascii_digit() || c == '-')?;
        let count = row[at..].split_whitespace().next()?.parse::<f64>().ok()?;
        table.insert(row[..at].trim().to_string(), count);
    }
    (table.get("all phases").copied().unwrap_or(0.0) > 0.0).then_some(table)
}

/// **Lowering and keying a program's units are billed to codegen.** A build
/// lowered each program and rendered and hashed each unit for its cache key
/// outside any phase, so the report put 0.8 s of a 7 s build under `other`:
/// a quarter of what a program's own functions cost went there. Doubling the
/// functions a program builds now grows `other` by under a seventh of what
/// it grows the whole build by. The middle end and emission take the rest.
///
/// Instruction counts rather than times, read where the platform counts them;
/// the doubling cancels what every build pays alike.
#[test]
fn lowering_and_unit_keys_are_billed_to_codegen_not_other() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let table = |n: usize| {
        let (items, body) = many_instantiated_types(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        for phase in ["middle", "emit", "other"] {
            run.says(&format!("\n  {phase} "));
        }
        phase_table(&run.all())
    };
    let (Some(small), Some(large)) = (table(200), table(400)) else {
        return;
    };
    let grew = |phase: &str| large[phase] - small[phase];
    let (other, whole) = (grew("other"), grew("all phases"));
    assert!(
        other <= whole / 7.0,
        "doubling the program grew `other` by {other:.1} M instructions, \
         {:.0}% of the build's {whole:.1} M",
        100.0 * other / whole
    );
}

/// **A release build builds each LLVM module once.** Every unit's module was
/// built, thrown away to learn which glue it asks for, and built again: 1.6%
/// of a release build. Now a cold build builds one module per object it
/// writes, the glue unit's included. A toolchain without the optimizing
/// backend refuses the build.
#[test]
fn a_release_build_builds_each_llvm_module_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_instantiated_types(3);
    let scratch = large_shape("native", &items, &body);
    let run = scratch.run_with_env(&["build", "--release", "//app"], &[("BURI_PROFILE", "1")]);
    if run.stderr.contains("built without `backend-llvm`") {
        run.exits(1);
        return;
    }
    run.ok();
    let count = |name: &str| -> u64 {
        let all = run.all();
        let line = all
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no `{name}` count in\n{}", indent(&all)));
        line.parse().unwrap()
    };
    let objects = count("objects compiled");
    assert!(objects > 2, "{objects} objects:\n{}", indent(&run.all()));
    assert_eq!(
        count("llvm modules built"),
        objects,
        "a module built for each object, once:\n{}",
        indent(&run.all())
    );
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "6\n");
}

/// `n` recursive functions, which nothing inlines, and a `main` printing the
/// sum of each at one: `n * (n + 1) / 2`.
fn many_recursive(n: usize) -> (String, String) {
    let items: String = (0..n)
        .map(|i| format!("fn f{i}(k: Int): Int {{\n    if (k <= 0) {{ {i} }} else {{ f{i}(k - 1) + 1 }}\n}}\n\n"))
        .collect();
    let calls: Vec<String> = (0..n).map(|i| format!("f{i}(1)")).collect();
    let body = format!(
        "    let _ = io.println(ctx, \"${{{}}}\").ignore();\n",
        calls.join(" + ")
    );
    (items, body)
}

/// **A unit is joined from its parts without copying the first.** A debug
/// build emits a unit's functions in parts of up to 512, and each part's code
/// was copied into a buffer of the unit's: a second copy of every unit's code,
/// which most units, being one part, never needed. Now a unit of one part is
/// that part, so a small program copies no code to join its units, and a unit
/// of more parts copies only the parts after its first. Both programs run.
#[test]
fn a_unit_is_joined_without_copying_its_first_part() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let copied = |n: usize| {
        let (items, body) = many_recursive(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            format!("{}\n", n * (n + 1) / 2)
        );
        work_count(&run.all(), "unit code bytes copied").unwrap()
    };
    assert_eq!(copied(3), 0.0, "one part a unit, and nothing copied");
    assert!(copied(600) > 0.0, "a unit of two parts joins them");
}

/// **A unit's object is written where it ends up.** Every byte of the object
/// file has its place in one buffer sized up front, so writing it copies
/// nothing: not a buffer grown a doubling at a time, and not a body copied
/// behind its header. A program of many functions builds and runs.
#[test]
fn an_object_is_written_without_copying_it() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let n = 300;
    let (items, body) = many_recursive(n);
    let scratch = large_shape("native", &items, &body);
    let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
    run.ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        format!("{}\n", n * (n + 1) / 2)
    );
    assert_eq!(work_count(&run.all(), "object bytes copied"), Some(0.0));
}

/// **A part's code is laid out in room made for it up front.** The code
/// buffer started empty and doubled as stencils went in, copying what it held
/// each time, megabytes for a large part. Now it starts with room for the
/// code the part's IR comes to, so no part of a program of many functions
/// grows it. The program runs.
#[test]
fn a_part_s_code_is_laid_out_without_growing_its_buffer() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let n = 600;
    let (items, body) = many_recursive(n);
    let scratch = large_shape("native", &items, &body);
    let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
    run.ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        format!("{}\n", n * (n + 1) / 2)
    );
    assert_eq!(
        work_count(&run.all(), "parts whose code outgrew its room"),
        Some(0.0),
        "{}",
        indent(&run.all())
    );
}

/// **A unit's symbols are put in their table in one pass.** An ELF object
/// lists its local symbols before its global ones, and each keeps the order
/// it was asked for in, so two builds of a program write the same bytes. A
/// program of many functions, local and shared glue among them, builds twice
/// to the same bytes and runs.
#[test]
fn an_object_s_symbols_keep_their_order_and_the_build_is_reproducible() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let n = 600;
    let (items, body) = many_recursive(n);
    let scratch = large_shape("native", &items, &body);
    scratch
        .run(&["build", "//app", "--check-reproducible"])
        .ok();
    scratch.run(&["build", "//app"]).ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        format!("{}\n", n * (n + 1) / 2)
    );
}

/// **A unit's relocations come out in address order, so writing its object
/// sorts none.** Each call's relocation is recorded where the call is laid
/// out, each pool word's where its slot is, and an entry's shims' between the
/// code's and the pool's. The writer takes them as they come and refuses one
/// out of order, so a test run's units, and a program of two parts whose
/// functions call each other, build only if they come in order. Both run.
#[test]
fn an_object_is_written_without_sorting_its_relocations() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let run = repo().run(&["test", "//..."]);
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    let n = 600;
    let (items, body) = many_recursive(n);
    let scratch = large_shape("native", &items, &body);
    scratch.run(&["build", "//app"]).ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        format!("{}\n", n * (n + 1) / 2)
    );
}

/// `n` functions, the `i`th dropping an empty list nested `i` deep, whose drop
/// glue is its own, and a `main` printing the sum of each at nought: `0`.
fn nested_lists_dropped(n: usize) -> (String, String) {
    let items: String = (1..=n)
        .map(|i| {
            let ty = format!("{}Int{}", "[".repeat(i), "]".repeat(i));
            format!("fn f{i}(k: Int): Int {{\n    let v: {ty} = [];\n    v.length() + k\n}}\n\n")
        })
        .collect();
    let calls: Vec<String> = (1..=n).map(|i| format!("f{i}(0)")).collect();
    let body = format!(
        "    let _ = io.println(ctx, \"${{{}}}\").ignore();\n",
        calls.join(" + ")
    );
    (items, body)
}

/// **An ELF unit places its code past its glue by a search, not a walk.** On
/// ELF each shared glue body is cut out of a unit's code into a section of
/// its own, and every symbol and relocation in the code moves back by the
/// glue cut before it. Each one walked the cuts from the first, so a unit
/// with twice the glue and twice the code walked about four times the cuts:
/// 3.65 times, from 40 glue bodies to 80. A binary search asks the logarithm
/// of the cuts instead, 2.36 times; three times is the bound. The program
/// runs.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "not run here: only ELF objects carve their glue out"
)]
fn an_elf_unit_places_its_code_past_its_glue_by_a_search() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let searched = |n: usize| {
        let (items, body) = nested_lists_dropped(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "0\n");
        work_count(&run.all(), "glue cuts searched").unwrap()
    };
    let (small, large) = (searched(40), searched(80));
    assert!(small > 0.0, "40 glue bodies, and no cut searched");
    assert!(
        large <= small * 3.0,
        "{large:.0} glue cuts searched for 80 glue bodies, {:.2} times the {small:.0} for 40",
        large / small
    );
}

/// **A Linux link looks a symbol up a few times, not every relocation.** The
/// in-process ELF linker asked its GOT for the slot of every relocation it
/// wrote, its discarded groups for the section every relocation reached,
/// and its globals for every local symbol, so a link of a small program
/// made 52,067 lookups for 8,858 relocations. Now only a GOT relocation asks
/// the GOT, only a section reached the first time asks the discarded groups,
/// and only a global asks the globals: 18,316. Once a program linked no
/// unwinder, 2,719 relocations were left for the same fixed cost; now a symbol
/// is worked out only when a relocation asks, and the symbol table reads the
/// winners off the globals once, rather than asking for each by name: about
/// 5,400. Most of those are the runtime's globals being resolved, a cost a
/// link pays once whatever the program, so a smaller runtime (1,884
/// relocations, 6,150 lookups) could cross a bound on the two's ratio. The
/// bound is on what the program adds instead: 80 more functions add at most
/// three lookups for each relocation they add. Each program runs.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "not run here: only a Linux link is written in process as ELF"
)]
fn a_linux_link_looks_a_symbol_up_a_few_times_not_every_relocation() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let linked = |n: usize| {
        let (items, body) = nested_lists_dropped(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "0\n");
        let report = run.all();
        let relocations = work_count(&report, "relocations linked in process").unwrap();
        let lookups = work_count(&report, "lookups linking in process").unwrap();
        (relocations, lookups)
    };
    let (small, large) = (linked(1), linked(81));
    println!("relocations, lookups: {small:?} for 1 function, {large:?} for 81");
    let added = (large.0 - small.0, large.1 - small.1);
    assert!(
        added.0 > 0.0,
        "80 more functions linked no more relocations in process"
    );
    assert!(
        added.1 <= added.0 * 3.0,
        "80 more functions added {} lookups for {} relocations",
        added.1,
        added.0
    );
}

/// **A Linux link writes its `RELATIVE` entries in address order, sorting
/// none.** The in-process ELF linker wrote the GOT's entries after every
/// section's and then sorted them all, since the GOT sits before the data.
/// Now it writes the GOT's where the GOT is laid out, so every entry follows
/// the one before it and no sort is needed. The program runs.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "not run here: only a Linux link is written in process as ELF"
)]
fn a_linux_link_writes_its_relative_entries_in_order() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = large_shape("native", "", "");
    let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
    run.ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let report = run.all();
    assert!(
        work_count(&report, "relocations linked in process").unwrap() > 0.0,
        "nothing linked in process:\n{}",
        indent(&report)
    );
    assert_eq!(
        work_count(&report, "relative relocations out of order"),
        Some(0.0),
        "{}",
        indent(&report)
    );
}

/// **A Linux link works an address out without reading a section's name.**
/// Every relocation's target address was worked out by reading the name of
/// the section it reaches, to catch an `.eh_frame`, which is left out. Now the
/// name is read only for a section that has no address, so a link reads a
/// handful of names for its thousands of relocations: under one in a hundred
/// is the bound. The program runs.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "not run here: only a Linux link is written in process as ELF"
)]
fn a_linux_link_reads_a_section_s_name_only_for_one_it_left_out() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = large_shape("native", "", "");
    let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
    run.ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let report = run.all();
    let relocations = work_count(&report, "relocations linked in process").unwrap();
    let names = work_count(&report, "section names read linking in process").unwrap();
    assert!(
        relocations > 0.0,
        "nothing linked in process:\n{}",
        indent(&report)
    );
    assert!(
        names * 100.0 < relocations,
        "{names} section names read for {relocations} relocations"
    );
}

/// **The table of instantiated functions moves none of them as it fills.** It
/// started empty and doubled, and each doubling copied every function it held
/// to fresh memory, the dearest copy in a debug build. Now it starts with room
/// for every declared function, which a program's instantiations rarely
/// outnumber. Doubling moved 1,020 functions for the 604 this build makes,
/// more than one for each, so a quarter of one for each is a bound four times
/// clear of it. The program runs.
#[test]
fn the_function_table_moves_no_function_as_it_fills() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_recursive(600);
    let scratch = large_shape("native", &items, &body);
    let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
    run.ok();
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let ran = std::process::Command::new(binary).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "180300\n");
    let report = run.all();
    let moved = work_count(&report, "function rows moved").unwrap();
    let made = work_count(&report, "functions instantiated").unwrap();
    assert!(
        moved * 4.0 < made,
        "{moved} functions moved for {made} made"
    );
}

/// **The codegen units are named once a module, not once a function.** The
/// partition built each function's unit name, a fresh string, to find its
/// unit, so a program of 600 functions built 600 more names than one of 3.
/// Now a unit's name is built when its module first appears, and the two
/// programs, which reach the same modules, build the same number. Both run.
#[test]
fn codegen_units_are_named_once_a_module() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let named = |n: usize| {
        let (items, body) = many_recursive(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            format!("{}\n", n * (n + 1) / 2)
        );
        work_count(&run.all(), "unit names built").unwrap()
    };
    let few = named(3);
    assert!(few > 0.0, "the units are named");
    assert_eq!(named(600), few, "unit names built");
}

/// **On one thread, each lowered function is folded in as it is made.** The
/// lowering kept every function's result until the last was made, which
/// wrote each to memory nothing had touched and read it back from there for
/// the fold. On two threads the results still wait for one another, so the
/// count there is every function, and on one it is none. The program runs
/// either way.
#[test]
fn a_build_on_one_thread_folds_each_function_as_it_is_lowered() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_recursive(300);
    let held = |threads: &str| {
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", threads)],
        );
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "45150\n");
        work_count(&run.all(), "results held for a fold").unwrap()
    };
    assert_eq!(held("1"), 0.0, "one thread holds nothing");
    assert!(held("2") > 300.0, "two threads hold every function");
}

/// **A build on many threads works out each type's layout for the unit keys
/// once, as one thread does.** Each core keying units kept its own table of
/// the types it had rendered, so a type every unit reaches, such as `Str`,
/// was rendered once per core: on twelve cores, keying a large program cost
/// three times what it cost on one. The program runs.
#[test]
fn a_build_on_many_threads_keys_each_types_layout_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_instantiated_types(40);
    let keyed = |threads: &str| {
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", threads)],
        );
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        work_count(&run.all(), "type layouts keyed").unwrap()
    };
    let alone = keyed("1");
    assert!(alone > 40.0, "keyed {alone} types");
    assert_eq!(keyed("8"), alone, "type layouts keyed");
}

/// **A build starts its helper threads once, however many programs it
/// builds.** Every spread of whole-program work over the cores started fresh
/// threads with a 256 MB stack, about 400k instructions each: thousands per
/// large build. Now the threads that help are kept, at most one fewer than
/// the cores, so six programs start as many as one does. Every program runs.
#[test]
fn a_build_starts_its_helper_threads_once_however_many_programs_it_builds() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_recursive(60);
    let started = |programs: usize| {
        let scratch = large_shape("native", &items, &body);
        let build = scratch.read("app/BUILD.buri");
        let main = scratch.read("app/main.buri");
        for k in 1..programs {
            scratch.write(&format!("app{k}/BUILD.buri"), &build);
            scratch.write(&format!("app{k}/main.buri"), &main);
        }
        let run = scratch.run_with_env(
            &["build", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "4")],
        );
        run.ok();
        for k in 0..programs {
            let name = if k == 0 {
                "app".to_string()
            } else {
                format!("app{k}")
            };
            let binary = scratch.path(&format!(
                ".buri/out/native/{}/{name}/{name}",
                host_variant()
            ));
            let ran = std::process::Command::new(binary).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&ran.stdout), "1830\n", "{name}");
        }
        work_count(&run.all(), "helper threads started").unwrap()
    };
    assert_eq!(started(1), 3.0, "one program");
    assert_eq!(started(6), 3.0, "six programs");
}

/// **Lint looks each identifier a module writes up once.** It looked each up
/// in two tables, one for the names written outside an import and one for
/// the names counted as undeclared. A function of [`many_recursive`] writes
/// seven identifiers, so 200 more of them are 1,400 more identifiers, and the
/// two tables looked up 2,800 more names. The bound is 2,100, halfway. The
/// program runs.
#[test]
fn lint_looks_each_identifier_up_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let looked_up = |n: usize| {
        let (items, body) = many_recursive(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            format!("{}\n", n * (n + 1) / 2)
        );
        work_count(&run.all(), "names looked up for lint").unwrap()
    };
    let more = looked_up(400) - looked_up(200);
    assert!(
        more <= 2100.0,
        "{more} more names looked up for 1,400 more identifiers"
    );
}

/// **Lint hashes each source once, from the text the analysis loaded.** A
/// cold lint keys its records on the bytes it just analysed, so it reads no
/// file twice; a warm one finds every record and reads each file once to
/// check it, however many targets' closures hold it.
#[test]
fn lint_reads_and_hashes_each_source_once() {
    let scratch = Scratch::repo("profile-lint-hashes");
    scratch.write(
        "lib/money/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/money/lib.buri", "export fn cents(): I64 { 1 }\n");
    scratch.write(
        "lib/ledger/BUILD.buri",
        "library {\n  dependencies: [\"//lib/money\"]\n}\n",
    );
    scratch.write(
        "lib/ledger/lib.buri",
        "from \"//lib/money\" import { cents };\n\nexport fn total(): I64 { cents() }\n",
    );
    let lint = || {
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        let report = run.all();
        (
            work_count(&report, "source texts hashed").unwrap(),
            work_count(&report, "sources read for lint").unwrap(),
        )
    };
    assert_eq!(lint(), (2.0, 0.0), "a cold lint: hashed, read again");
    assert_eq!(lint(), (0.0, 2.0), "a warm lint: hashed, read again");
}

/// **Lint writes its records once a run, however many targets it analysed.**
/// Every record goes into one index, so a cold lint of three targets writes
/// one, a warm one writes none, and an edit writes one again.
#[test]
fn lint_writes_its_records_once_a_run() {
    let scratch = Scratch::repo("profile-lint-index");
    for (package, deps) in [
        ("money", ""),
        ("ledger", "  dependencies: [\"//lib/money\"]\n"),
        ("kit", ""),
    ] {
        scratch.write(
            &format!("lib/{package}/BUILD.buri"),
            &format!("library {{\n{deps}  visibility: [\"//visibility:public\"]\n}}\n"),
        );
        scratch.write(
            &format!("lib/{package}/lib.buri"),
            "export fn one(): I64 { 1 }\n",
        );
    }
    let lint = || {
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        work_count(&run.all(), "lint indexes written").unwrap()
    };
    assert_eq!(lint(), 1.0, "a cold lint of three targets");
    assert_eq!(lint(), 0.0, "a warm lint");
    scratch.write("lib/money/lib.buri", "export fn one(): I64 { 2 }\n");
    assert_eq!(lint(), 1.0, "a lint after an edit");
}

/// **Lint reads a package's files off the repository's listing** rather than
/// listing the package's directories again, unless the package holds a
/// directory that listing skips, such as `node_modules`. So does a build that
/// lints, for the graph errors it stops on.
#[test]
fn lint_lists_no_package_directory_the_repository_listing_holds() {
    let scratch = Scratch::repo("profile-lint-listing");
    scratch.write("REPO.buri", "lint {\n    check_during_build: true\n}\n");
    for package in ["money", "kit"] {
        scratch.write(
            &format!("lib/{package}/BUILD.buri"),
            "library {\n  visibility: [\"//visibility:public\"]\n}\n",
        );
        scratch.write(
            &format!("lib/{package}/lib.buri"),
            "export fn one(): I64 { 1 }\n",
        );
        scratch.write(
            &format!("lib/{package}/parts/two.buri"),
            "export fn two(): I64 { 2 }\n",
        );
    }
    let listed = |command: &str| {
        let run = scratch.run_with_env(&[command, "//..."], &[("BURI_PROFILE", "1")]);
        work_count(&run.all(), "package directories listed").unwrap()
    };
    assert_eq!(listed("lint"), 0.0, "a cold lint");
    assert_eq!(listed("lint"), 0.0, "a warm lint");
    assert_eq!(listed("build"), 0.0, "a build that lints");
    scratch.write(
        "lib/kit/node_modules/x/three.buri",
        "export fn three(): I64 { 3 }\n",
    );
    assert_eq!(
        listed("lint"),
        4.0,
        "a lint with lib/kit/node_modules on disk"
    );
}

/// **A build that lints walks a package the repository's listing can't answer
/// once**, for its graph errors and its lint pass both. Each walked it.
#[test]
fn a_build_that_lints_walks_a_package_directory_once() {
    let scratch = Scratch::repo("profile-lint-walk-once");
    scratch.write("REPO.buri", "lint {\n    check_during_build: true\n}\n");
    scratch.write("lib/kit/BUILD.buri", "library {}\n");
    scratch.write("lib/kit/lib.buri", "export fn one(): I64 { 1 }\n");
    scratch.write("lib/kit/node_modules/x/README.md", "Not a source.\n");
    for command in ["build", "test"] {
        let run = scratch.run_with_env(&[command, "//..."], &[("BURI_PROFILE", "1")]);
        assert_eq!(
            work_count(&run.all(), "package directories listed"),
            Some(3.0),
            "{command}:\n{}",
            run.all()
        );
    }
}

/// **A run that lints walks the repository once**, for the packages its graph
/// holds and the sources its lint pass reads. A build and a test run each
/// walked it twice, and `buri lint` walked it once for its session and again
/// for its records.
#[test]
fn a_run_that_lints_walks_the_repository_once() {
    let scratch = repo();
    scratch.write("REPO.buri", "lint {\n    check_during_build: true\n}\n");
    // The root, `lib`, `lib/a` and `lib/a/test`.
    let directories = 4.0;
    for command in ["build", "test", "lint"] {
        let run = scratch.run_with_env(&[command, "//..."], &[("BURI_PROFILE", "1")]);
        assert_eq!(
            work_count(&run.all(), "repository directories listed"),
            Some(directories),
            "{command}:\n{}",
            run.all()
        );
    }
}

/// **The repository walk asks the disk whether a directory is a root of its
/// own only where its listing holds a `REPO.buri`**. It asked once a
/// directory.
#[test]
fn the_repository_walk_asks_only_a_directory_listing_a_repo_buri_for_a_root() {
    let scratch = repo();
    scratch.write("inner/REPO.buri", "");
    scratch.write("inner/lib/BUILD.buri", "library {}\n");
    let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
    assert_eq!(
        work_count(&run.all(), "directories asked for roots"),
        Some(1.0),
        "{}",
        run.all()
    );
}

/// **A test run chooses the linker its suites' build keys name once**, not
/// once a suite: every native suite of a run links with the same one.
#[test]
fn a_test_run_selects_its_linker_once() {
    let scratch = repo();
    scratch.write(
        "lib/b/BUILD.buri",
        "library {\n  test { sources: [\"test/b.buri\"] }\n}\n",
    );
    scratch.write("lib/b/lib.buri", "export fn answer(): I64 { 43 }\n");
    scratch.write(
        "lib/b/test/b.buri",
        "from \"//lib/b\" import { answer };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"b answers\" {\n  assert.equal(answer(), 43);\n}\n",
    );
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    assert_eq!(run.tests_passed(), 2, "{}", run.all());
    assert_eq!(
        work_count(&run.all(), "linkers selected for keys"),
        Some(1.0),
        "{}",
        run.all()
    );
}

/// **A test run keys its build graph from the build files it loaded**, so a
/// package the tested target doesn't reach costs no read of its `BUILD.buri`
/// when the run keys its build.
#[test]
fn a_test_run_reads_no_build_file_again_to_key_its_graph() {
    let read = |with_package: bool| {
        let scratch = repo();
        if with_package {
            scratch.write("lib/c/BUILD.buri", "library {}\n");
            scratch.write("lib/c/lib.buri", "export fn c(): I64 { 1 }\n");
        }
        let run = scratch.run_with_env(&["test", "//lib/a"], &[("BURI_PROFILE", "1")]);
        assert_eq!(run.tests_passed(), 1, "{}", run.all());
        work_count(&run.all(), "files read for keys").unwrap()
    };
    assert_eq!(read(true), read(false));
}

/// **A test run reads each source off the disk once**, though its key, its
/// parse and lint each read it. Opening a source again cost more than reading
/// its bytes did.
#[test]
fn a_test_run_reads_each_source_off_the_disk_once() {
    let read = |sources: usize| {
        let scratch = repo();
        let names: Vec<String> = (0..sources).map(|i| format!("\"m{i}.buri\"")).collect();
        scratch.write(
            "lib/a/BUILD.buri",
            &format!(
                "library {{\n  sources: [{}]\n  test {{ sources: [\"test/a.buri\"] }}\n}}\n",
                names.join(", ")
            ),
        );
        for i in 0..sources {
            scratch.write(
                &format!("lib/a/m{i}.buri"),
                &format!("export fn f{i}(): I64 {{ {i} }}\n"),
            );
        }
        let run = scratch.run_with_env(&["test", "//lib/a"], &[("BURI_PROFILE", "1")]);
        assert_eq!(run.tests_passed(), 1, "{}", run.all());
        work_count(&run.all(), "source files read").unwrap()
    };
    assert_eq!(read(3) - read(1), 2.0);
}

/// **A lint makes no finding for a rule the repository has turned off**, so
/// ordinary comments cost nothing under the default rules. `no-comments` is off
/// unless `REPO.buri` names it, and every comment was a finding made, recorded
/// and then dropped.
#[test]
fn a_lint_makes_no_finding_for_a_rule_turned_off() {
    let made = |comments: usize| {
        let scratch = Scratch::repo("profile-rules-off");
        scratch.write("lib/money/BUILD.buri", "library {}\n");
        let source: String = (0..comments)
            .map(|i| format!("// one of the comments\nexport fn f{i}(): I64 {{ {i} }}\n"))
            .collect();
        scratch.write("lib/money/lib.buri", &source);
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        work_count(&run.all(), "lint findings made for rules turned off")
    };
    assert_eq!(made(2), Some(0.0), "two comments");
    assert_eq!(made(8), Some(0.0), "eight comments");
}

/// **A lint keeps only the imported names a module writes**, which are all
/// `unused-import` asks about. Every distinct name the module wrote was copied
/// out and kept, however many functions it declared.
#[test]
fn a_lint_keeps_only_imported_names_for_unused_imports() {
    let kept = |functions: usize| {
        let scratch = Scratch::repo("profile-imported-names");
        scratch.write("lib/money/BUILD.buri", "library {}\n");
        let mut source = String::from(
            "from \"core/math\" import * as math;\nfrom \"core/str\" import * as unread;\n",
        );
        for i in 0..functions {
            source.push_str(&format!(
                "export fn f{i}(a{i}: Float): Float {{ math.squareRoot(a{i}) }}\n"
            ));
        }
        scratch.write("lib/money/lib.buri", &source);
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        assert!(
            run.all().contains("[unused-import]") && run.all().contains("unread"),
            "the unread import is still reported:\n{}",
            run.all()
        );
        work_count(&run.all(), "lint names kept for unused imports")
    };
    assert_eq!(kept(2), Some(1.0), "two functions");
    assert_eq!(kept(8), Some(1.0), "eight functions");
}

/// **`todo-comment` reads only the comments.** The whole of every module was
/// searched for the markers, code and all, and a hit was then asked whether a
/// comment held it.
#[test]
fn todo_comment_searches_only_the_comments() {
    let searched = |functions: usize| {
        let scratch = Scratch::repo("profile-marker-search");
        scratch.write("lib/money/BUILD.buri", "library {}\n");
        let mut source = String::from("// TODO: name the units\n");
        for i in 0..functions {
            source.push_str(&format!("export fn f{i}(): I64 {{ {i} }}\n"));
        }
        scratch.write("lib/money/lib.buri", &source);
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        assert!(
            run.all().contains("[todo-comment]"),
            "the marker is still reported:\n{}",
            run.all()
        );
        work_count(&run.all(), "comment bytes searched for markers")
    };
    let two = searched(2);
    assert!(two.is_some_and(|n| n > 0.0), "the comment is searched");
    assert_eq!(two, searched(8), "two functions against eight");
}

/// **`oversized-function` reads a module's tables only where a body is longer
/// than the limit.** Every module's nodes were read for the tables a body's
/// length leaves out, though a table can only shorten a body.
#[test]
fn oversized_function_reads_tables_only_for_a_long_body() {
    let read = |long: bool| {
        let scratch = Scratch::repo("profile-shape-tables");
        scratch.write("lib/money/BUILD.buri", "library {}\n");
        let lines = if long { 45 } else { 3 };
        let body: String = (0..lines).map(|i| format!("  let a{i} = {i};\n")).collect();
        scratch.write(
            "lib/money/lib.buri",
            &format!("export fn f(): [I64] {{\n{body}  [a0, a1, a2]\n}}\n"),
        );
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        assert_eq!(
            run.all().contains("[oversized-function]"),
            long,
            "oversized-function as before:\n{}",
            run.all()
        );
        work_count(&run.all(), "nodes read for tables")
    };
    assert_eq!(read(false), Some(0.0), "a short body");
    assert!(read(true).is_some_and(|n| n > 0.0), "a long body");
}

/// **`dead-code` asks the disk only about imports into the package it
/// lints.** Every import was resolved, a file lookup each for another
/// package's, though only one naming a file of the same package says anything
/// about its exports.
#[test]
fn dead_code_resolves_only_imports_into_its_own_package() {
    let resolved = |packages: usize| {
        let scratch = Scratch::repo("profile-dead-code-imports");
        let mut source = String::from("from \"//lib/money/cents.buri\" import { cents };\n");
        let mut sum = String::from("cents()");
        for i in 0..packages {
            scratch.write(
                &format!("lib/p{i}/BUILD.buri"),
                "library {\n    visibility: [\"//visibility:public\"]\n}\n",
            );
            scratch.write(
                &format!("lib/p{i}/lib.buri"),
                &format!("export fn v{i}(): I64 {{ {i} }}\n"),
            );
            source.push_str(&format!("from \"//lib/p{i}\" import {{ v{i} }};\n"));
            sum.push_str(&format!(" + v{i}()"));
        }
        source.push_str(&format!("export fn total(): I64 {{ {sum} }}\n"));
        let deps: Vec<String> = (0..packages).map(|i| format!("\"//lib/p{i}\"")).collect();
        scratch.write(
            "lib/money/BUILD.buri",
            &format!(
                "library {{\n    sources: [\"cents.buri\"]\n    dependencies: [{}]\n}}\n",
                deps.join(", ")
            ),
        );
        scratch.write("lib/money/lib.buri", &source);
        scratch.write("lib/money/cents.buri", "export fn cents(): I64 { 1 }\n");
        let run = scratch.run_with_env(&["lint", "//lib/money"], &[("BURI_PROFILE", "1")]);
        run.ok();
        assert!(
            !run.all().contains("[dead-code]"),
            "the sibling's export is imported:\n{}",
            run.all()
        );
        work_count(&run.all(), "lint imports resolved for dead code")
    };
    assert_eq!(resolved(2), Some(1.0), "imports from two other packages");
    assert_eq!(resolved(8), Some(1.0), "imports from eight other packages");
}

/// A build checking several libraries together reads each module's import
/// lines once, not once for every library that reaches the module.
#[test]
fn a_shared_check_reads_each_import_line_once() {
    let read = |libraries: usize| {
        let scratch = Scratch::repo("profile-reach-imports");
        scratch.write(
            "lib/base/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        scratch.write(
            "lib/base/lib.buri",
            "export fn size(n: I64): I64 { n + 1 }\n",
        );
        for i in 0..libraries {
            scratch.write(
                &format!("lib/p{i}/BUILD.buri"),
                "library {\n    dependencies: [\"//lib/base\"]\n}\n",
            );
            scratch.write(
                &format!("lib/p{i}/lib.buri"),
                &format!(
                    "from \"//lib/base\" import {{ size }};\nexport fn v{i}(): I64 {{ size({i}) }}\n"
                ),
            );
        }
        let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        work_count(&run.all(), "import lines read for reach").unwrap()
    };
    assert_eq!(
        read(8) - read(2),
        6.0,
        "six more libraries, one import line each"
    );
}

/// **`unused-variable` walks each body once**: what is read and what a `let`
/// binds come off the same walk, which was two.
#[test]
fn unused_variables_walk_each_body_once() {
    let walked = |functions: usize| {
        let scratch = Scratch::repo("profile-unused-variables");
        scratch.write("lib/money/BUILD.buri", "library {}\n");
        let source: String = (0..functions)
            .map(|i| format!("export fn f{i}(a: I64): I64 {{\n    let b = a;\n    a\n}}\n"))
            .collect();
        scratch.write("lib/money/lib.buri", &source);
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        assert_eq!(
            run.all().matches("[unused-variable]").count(),
            functions,
            "each `b` is reported:\n{}",
            run.all()
        );
        work_count(&run.all(), "nodes lint walks in bodies")
    };
    let (two, eight) = (walked(2), walked(8));
    assert_eq!(
        two.map(|n| n / 2.0),
        eight.map(|n| n / 8.0),
        "the same walk a body"
    );
    // A block, the `let`'s value and the tail: three expressions a body.
    assert_eq!(two, Some(2.0 * 3.0), "one walk of each body");
}

/// **Lint walks each body once for every rule that reads it a node at a
/// time.** The census, `unused-variable`, `ignored-result`,
/// `hand-rolled-ignore`, `deep-nesting`, `unused-context` and
/// `unused-context-bound` took a walk each, and the last took two.
#[test]
fn lint_walks_each_body_once_for_every_rule() {
    let walked = |functions: usize| {
        let scratch = Scratch::repo("profile-lint-walks");
        scratch.write("lib/money/BUILD.buri", "library {}\n");
        let mut source = String::from(
            "from \"core/io\" import * as io;\n\
             from \"platform/effect\" import { IoError, Stdout };\n",
        );
        for i in 0..functions {
            source.push_str(&format!(
                "export fn f{i}<C: Stdout>(ctx: C, r: Result<(), IoError>): Result<(), IoError> {{\n\
                 \x20   let b = r;\n\
                 \x20   io.println(ctx, \"x\")\n\
                 }}\n"
            ));
        }
        scratch.write("lib/money/lib.buri", &source);
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        assert_eq!(
            run.all().matches("[unused-variable]").count(),
            functions,
            "each `b` is reported:\n{}",
            run.all()
        );
        work_count(&run.all(), "nodes lint walks in bodies")
    };
    let (two, eight) = (walked(2), walked(8));
    assert_eq!(
        two.map(|n| n / 2.0),
        eight.map(|n| n / 8.0),
        "the same walk a body"
    );
    // The block and the `let`'s value are two expressions, and the call is
    // four, as `io.println(ctx, "x")` alone reads.
    assert_eq!(two, Some(2.0 * 6.0), "one walk of each body");
}

/// **The repository's listing asks about nothing the directory listing already
/// said**: only a symbolic link is asked what it points at, and a file under a
/// linked directory is still in the listing.
#[test]
fn the_repository_listing_asks_only_about_symbolic_links() {
    let scratch = Scratch::repo("profile-listing-asks");
    scratch.write(
        "lib/money/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/money/lib.buri", "export fn one(): I64 { 1 }\n");
    scratch.write(
        "vendor/node_modules/kept/stray.buri",
        "export fn stray(): I64 { 3 }\n",
    );
    let lint = || scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
    let asked = |run: &str| work_count(run, "listed entries asked about").unwrap();
    assert_eq!(asked(&lint().all()), 0.0, "a repository with no links");
    std::os::unix::fs::symlink(
        "../../vendor/node_modules/kept",
        scratch.path("lib/money/linked"),
    )
    .unwrap();
    let run = lint().all();
    assert!(
        run.contains("lib/money/linked/stray.buri belongs to no library or binary"),
        "{run}"
    );
    assert!(asked(&run) > 0.0, "a repository with a linked directory");
}

/// **A page's repository reads its packages' files off one listing** of the
/// repository rather than listing each package's directories, and still stops
/// on a file no rule lists.
#[test]
fn a_page_repository_lists_no_package_directory() {
    let scratch = Scratch::repo("profile-page-listing");
    scratch.write(
        "page.md",
        &[
            "```textproto file=lib/a/BUILD.buri\nlibrary {}\n```\n",
            "```buri file=lib/a/lib.buri\nexport fn a(): Int {\n    1\n}\n```\n",
            "```buri file=lib/a/parts/stray.buri\nexport fn stray(): Int {\n    2\n}\n```\n",
        ]
        .join("\n"),
    );
    let run = scratch.run_with_env(&["docs", "test", "page.md"], &[("BURI_PROFILE", "1")]);
    assert!(
        run.all()
            .contains("lib/a/parts/stray.buri belongs to no library or binary"),
        "{}",
        run.all()
    );
    assert_eq!(
        work_count(&run.all(), "package directories listed"),
        Some(0.0)
    );
}

/// **Lint reads its token rules' tokens off the parse** rather than lexing
/// each file again: a build that lints and a lint after an edit lex nothing a
/// second time, and still report what those rules find. A file the parser
/// lost its place in is lexed again, once, for the token before that place.
#[test]
fn lint_lexes_again_only_a_file_that_does_not_parse() {
    let scratch = Scratch::repo("profile-lint-lexes");
    scratch.write("REPO.buri", "lint {\n    check_during_build: true\n}\n");
    scratch.write(
        "lib/money/BUILD.buri",
        "library {\n  sources: [\"more.buri\"]\n}\n",
    );
    let lib = "// TODO: round half to even.\nexport fn cents(): I64 { 1 }\n";
    scratch.write("lib/money/lib.buri", lib);
    scratch.write("lib/money/more.buri", "export fn more(): I64 { 2 }\n");
    let lexed = |command: &str| {
        let run = scratch.run_with_env(&[command, "//..."], &[("BURI_PROFILE", "1")]);
        let report = run.all();
        assert!(report.contains("[todo-comment]"), "{command}:\n{report}");
        work_count(&report, "files lexed again for lint").unwrap()
    };
    assert_eq!(lexed("build"), 0.0, "a build that lints");
    scratch.write(
        "lib/money/lib.buri",
        &format!("{lib}\nexport fn two(): I64 {{ 2 }}\n"),
    );
    assert_eq!(lexed("lint"), 0.0, "a lint after an edit");
    scratch.write("lib/money/more.buri", "export fn more(: I64 { 2 }\n");
    assert_eq!(lexed("lint"), 1.0, "a lint of a file that does not parse");
}

/// Asserts that `work(2n)` is at most 2.3 times `work(n)`. Where the platform
/// has no counter, there is nothing to compare and this asserts nothing.
///
/// For a count the compiler keeps, which no load can move: the kernel's work
/// on a thread only ever adds to its instructions, and under load once added
/// more than half to one build's, which a growth bound can't tell from a
/// quadratic.
fn grows_linearly(what: &str, work: impl Fn(usize) -> Option<f64>, n: usize) {
    let (Some(small), Some(large)) = (work(n), work(2 * n)) else {
        return;
    };
    assert!(
        large <= small * 2.3,
        "{what}: {large:.0} at {}, {:.2} times the {small:.0} at {n}",
        2 * n,
        large / small
    );
}

/// Builds tuples of `n` elements, takes one apart and compares two.
fn long_tuple(n: usize) -> (String, String) {
    let types: Vec<&str> = (0..n)
        .map(|i| if i % 2 == 0 { "Int" } else { "Str" })
        .collect();
    let values: Vec<String> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("k + {i}")
            } else {
                String::from("s")
            }
        })
        .collect();
    let names: Vec<String> = (0..n).map(|i| format!("a{i}")).collect();
    let summed: Vec<String> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("a{i}")
            } else {
                format!("a{i}.length()")
            }
        })
        .collect();
    let items = format!(
        "fn make<C: Allocator>(ctx: C, k: Int): ({types}) {{\n    \
         let s = \"u\".repeat(ctx, 2);\n    ({values})\n}}\n\n\
         fn sum(t: ({types})): Int {{\n    let ({names}) = t;\n    {summed}\n}}\n",
        types = types.join(", "),
        values = values.join(", "),
        names = names.join(", "),
        summed = summed.join(" + "),
    );
    let body = String::from(
        "    let (a, b) = (make(ctx, 1), make(ctx, 2));\n    \
         let _ = io.println(ctx, \"${sum(a)} ${a == b} ${a < b}\").ignore();\n",
    );
    (items, body)
}

/// An enum of `n` variants, and a match of `n` arms over it, over an `Int` and
/// over a `Str`. With `pairs`, a match over a pair of them as well, whose arms
/// are the diagonal.
fn long_matches(n: usize, pairs: bool) -> (String, String) {
    let variants: String = (0..n).map(|i| format!("    V{i},\n")).collect();
    let from_int: String = (0..n - 1)
        .map(|i| format!("        {i} => .V{i},\n"))
        .collect();
    let to_int: String = (0..n).map(|i| format!("        .V{i} => {i},\n")).collect();
    let words: String = (0..n)
        .map(|i| format!("        \"w{i}\" => {i},\n"))
        .collect();
    let diagonal: String = (0..n)
        .map(|i| format!("        (.V{i}, .V{i}) => {i},\n"))
        .collect();
    let mut items = format!(
        "enum E {{\n{variants}}}\n\n\
         fn nth(i: Int): E {{\n    match (i) {{\n{from_int}        _ => .V{},\n    }}\n}}\n\n\
         fn code(e: E): Int {{\n    match (e) {{\n{to_int}    }}\n}}\n\n\
         fn word(w: Str): Int {{\n    match (w) {{\n{words}        _ => 0 - 1,\n    }}\n}}\n",
        n - 1
    );
    let mut body = String::from(
        "    let w = word(\"w2\");\n    let _ = io.println(ctx, \"${code(nth(3))} ${w}\").ignore();\n",
    );
    if pairs {
        items.push_str(&format!(
            "\nfn same(a: E, b: E): Int {{\n    match ((a, b)) {{\n{diagonal}        _ => 0 - 1,\n    }}\n}}\n"
        ));
        body.push_str("    let _ = io.println(ctx, \"${same(nth(1), nth(1))}\").ignore();\n");
    }
    (items, body)
}

/// **A debug build's emission is linear in the length of a function.** The
/// copy-and-patch backend asked, for every branch it might fuse with the
/// comparison before it, how often the compared value is used, and answered by
/// reading the whole function: a function of `n` instructions took `n²`. A
/// tuple of 400 elements built and taken apart took 1.24 B instructions to
/// emit, 3.5 times what 200 took.
///
/// Counted in operand lists read and dominator steps, which no load can move.
#[test]
fn a_debug_builds_emission_is_linear_in_a_functions_length() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    each_grows_linearly(
        "emitting a long tuple's functions",
        &["ir operand lists read", "dominator steps"],
        "native",
        long_tuple,
        300,
    );
}

/// **Native emission searches a function for loops only when it has one.** A
/// match's join is laid out ahead of its arms, so the edges into it run back
/// in the layout, and each function with a match was searched with a
/// dominator tree. Each function here has a match and no loop, and calls
/// itself, so it is not inlined. Counted in functions searched for loops.
#[test]
fn native_emission_searches_no_loop_free_function_for_loops() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let searched = |n| {
        let (items, body) = loop_free_matches(n);
        counted_work("native", &items, &body, "functions searched for loops")
    };
    let (few, more) = (searched(10), searched(20));
    assert!(few.is_some(), "no count of functions searched for loops");
    assert_eq!(
        few, more,
        "10 functions with a match and 20 were searched differently"
    );
}

/// `n` functions with a match and no loop, each calling itself.
fn loop_free_matches(n: usize) -> (String, String) {
    let fns: String = (0..n)
        .map(|i| {
            format!(
                "fn weigh{i}(e: E, k: Int): Int {{\n    \
                 let r = match (e) {{ .A => k + {i}, .B => k * 2, .C => k + 3 }};\n    \
                 if (r > 1000) {{ r }} else {{ weigh{i}(e, r + 5) % 1000003 + 1 }}\n}}\n\n"
            )
        })
        .collect();
    let items = format!("enum E {{ A, B, C }}\n\n{fns}");
    let sum: Vec<String> = (0..n).map(|i| format!("weigh{i}(.B, {i})")).collect();
    let body = format!(
        "    let _ = io.println(ctx, \"${{{}}}\").ignore();\n",
        sum.join(" + ")
    );
    (items, body)
}

/// **JavaScript emission is linear in a match's arms.** A match is a chain of
/// tests, and the folder that turns each `if`/`else` of returns into a
/// conditional copied the rest of the chain at every arm.
#[test]
fn javascript_emission_is_linear_in_a_matchs_arms() {
    grows_linearly(
        "emitting long matches as JavaScript",
        |n| {
            let (items, body) = long_matches(n, false);
            counted_work("node", &items, &body, "javascript nodes copied")
        },
        500,
    );
}

/// **The JavaScript minifier's local cleanup is linear in a function's
/// length.** Cleanup runs over a function's whole body round after round,
/// until nothing changes, so the work per node must not grow with the body.
#[test]
fn javascript_cleanup_is_linear_in_a_functions_length() {
    grows_linearly(
        "cleaning up a long function's JavaScript",
        |n| {
            let (items, body) = long_body(n);
            counted_work("node", &items, &body, "javascript cleanup nodes")
        },
        200,
    );
}

/// **The JavaScript emitter remembers only the nodes that mark locals.** A
/// node reached twice must mark its locals once, and remembering every node
/// visited was a set insert each. A function of `Int`s marks none, so the count
/// stays put as it grows.
#[test]
fn javascript_emission_remembers_only_nodes_that_mark_locals() {
    let remembered = |n| {
        let (items, body) = long_body(n);
        counted_work(
            "node",
            &items,
            &body,
            "javascript nodes remembered as marked",
        )
        .unwrap()
    };
    let (small, large) = (remembered(100), remembered(200));
    assert_eq!(
        small, large,
        "{large:.0} nodes remembered as marked for 200 bindings, {small:.0} for 100"
    );
}

/// **The JavaScript emitter walks only the bodies that have marks.** It
/// walked every body for where its sharing marks go, and a body of `Int`s has
/// none. A count of the bodies walked, which no load can move.
#[test]
fn javascript_emission_walks_only_bodies_with_marks() {
    let walked = |n| {
        let (items, body) = twin_helpers(n);
        counted_work("node", &items, &body, "javascript bodies walked for marks").unwrap()
    };
    let (few, many) = (walked(20), walked(40));
    assert_eq!(
        few, many,
        "{many} bodies walked for marks with 40 helpers of `Int`s, {few} with 20"
    );
}

/// **The JavaScript emitter probes an intrinsic once, not once per call.**
/// Whether a call to an intrinsic may be pasted at its call site is learned
/// from an expansion against placeholders, and that expansion was built again
/// at every call. A count of the expansions probed, which no load can move,
/// and the program still prints what its source says.
#[test]
fn javascript_emission_probes_an_intrinsic_once() {
    let calls = |n: usize| {
        let sum: Vec<String> = (0..n).map(|i| format!("s.trim().length() * {i}")).collect();
        let items = format!("fn total(s: Str): Int {{\n    {}\n}}\n", sum.join(" + "));
        let body =
            "    let _ = io.println(ctx, \"total ${total(\" a\")}\").ignore();\n".to_string();
        (items, body)
    };
    let probed = |n| {
        let (items, body) = calls(n);
        counted_work(
            "node",
            &items,
            &body,
            "javascript intrinsic expansions probed",
        )
        .unwrap()
    };
    let (few, many) = (probed(20), probed(40));
    assert_eq!(
        few, many,
        "{many} intrinsic expansions probed for 40 calls, {few} for 20"
    );
    let (items, body) = calls(12);
    large_shape("node", &items, &body)
        .run(&["run", "//app"])
        .ok()
        .says("total 66");
}

/// A function of `n` bindings, each read twice by the next. It calls itself,
/// so it is never inlined into `main`.
fn long_body(n: usize) -> (String, String) {
    let lets: String = (1..n)
        .map(|i| {
            format!(
                "    let v{i} = (v{p} + v{p} / 2) % 1000 + {i};\n",
                p = i - 1
            )
        })
        .collect();
    let items = format!(
        "fn walk(n: Int): Int {{\n    let v0 = n * 3;\n{lets}    \
         if (n > 1000) {{ walk(n - 1) }} else {{ v{} }}\n}}\n",
        n - 1
    );
    let body = String::from("    let _ = io.println(ctx, \"${walk(7)}\").ignore();\n");
    (items, body)
}

/// **Checking a match is linear in its arms.** Each arm of a match over a
/// pair is asked whether the arms before it already cover it.
#[test]
fn checking_a_match_over_pairs_is_linear_in_its_arms() {
    grows_linearly(
        "checking a match over pairs",
        |n| {
            let (items, body) = long_matches(n, true);
            counted_work("node", &items, &body, "pattern rows specialized")
        },
        500,
    );
}

/// **Checking a pattern is linear in the names it binds.** A `let` asked
/// whether the whole value could carry an effect once per name it binds, a
/// walk of the value's type each time: a tuple of 2,000 elements taken apart
/// took 1.2 B instructions to check.
#[test]
fn checking_a_pattern_is_linear_in_the_names_it_binds() {
    grows_linearly(
        "checking a long tuple's functions",
        |n| {
            let (items, body) = long_tuple(n);
            counted_work(
                "node",
                &items,
                &body,
                "types asked whether they carry an effect",
            )
        },
        1000,
    );
}

/// A variant of `n` strings, two of them taken apart, and an `else if` chain
/// comparing them field by field.
fn long_branching(n: usize) -> (String, String) {
    let types = vec!["Str"; n].join(", ");
    let made = vec!["s"; n].join(", ");
    let left: Vec<String> = (0..n).map(|i| format!("a{i}")).collect();
    let right: Vec<String> = (0..n).map(|i| format!("b{i}")).collect();
    let chain: Vec<String> = (0..n)
        .map(|i| format!("if (a{i} != b{i}) {{ {i} }}"))
        .collect();
    let items = format!(
        "enum W {{\n    T({types}),\n    Empty,\n}}\n\n\
         fn make<C: Allocator>(ctx: C, k: Int): W {{\n    \
         let s = \"w\".repeat(ctx, k);\n    .T({made})\n}}\n\n\
         fn differ(a: W, b: W): Int {{\n    match ((a, b)) {{\n        \
         (.T({left}), .T({right})) => {chain} else {{ 0 - 1 }},\n        \
         _ => 0 - 2,\n    }}\n}}\n",
        left = left.join(", "),
        right = right.join(", "),
        chain = chain.join(" else "),
    );
    let body = String::from(
        "    let _ = io.println(ctx, \"${differ(make(ctx, 1), make(ctx, 2))}\").ignore();\n",
    );
    (items, body)
}

/// **Reference counting is linear in the length of a branching expression.**
/// The `rc` pass copied its live set at every node and at every branch, so an
/// `else if` chain over `n` live fields copied `n` sets of up to `n` names:
/// 0.16 B instructions at 800 fields, 3.5 times what 400 took.
///
/// Counted in the live set's entries written, walked and copied.
#[test]
fn reference_counting_is_linear_in_a_long_branching_expression() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "planning the reference counts of a long `else if` chain",
        |n| {
            let (items, body) = long_branching(n);
            counted_work("native", &items, &body, "rc live entries touched")
        },
        400,
    );
}

/// `n` functions that pass on a value of a type nested deeper than reference
/// counting's classifier walks, chained in `main`.
fn deep_type_passed_on(n: usize) -> (String, String) {
    let depth = 12;
    let ty = format!("{}Int{}", "N<".repeat(depth), ">".repeat(depth));
    let items: String = std::iter::once(String::from(
        "struct N<T>(T);\n\nfn open<T>(x: N<T>): T {\n    let N(v) = x;\n    v\n}\n\n",
    ))
    .chain((0..n).map(|i| format!("fn g{i}(x: {ty}): {ty} {{\n    x\n}}\n\n")))
    .collect();
    let made = format!("{}k{}", "N(".repeat(depth), ")".repeat(depth));
    let passed = (0..n).fold(String::from("d"), |inner, i| format!("g{i}({inner})"));
    let opened = format!("{}{passed}{}", "open(".repeat(depth), ")".repeat(depth));
    let body = format!(
        "    let k = 3;\n    let d = {made};\n    let _ = io.println(ctx, \"${{{opened}}}\").ignore();\n"
    );
    (items, body)
}

/// **Reference counting walks a type once, however often it's asked about.**
/// The classifier keeps no answer that its depth bound cut short, so it walked
/// a type nested past the bound again at each value of it. 9 types in every
/// such walk, at each of a program's uses: middle and emission grew by 3.5%
/// and 1.3% on a large workspace. Its answers to the questions a pass asks are
/// kept whatever the depth.
///
/// Counted in the types walked: twice the functions add no walks.
#[test]
fn reference_counting_walks_a_deep_type_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let walks = |n| {
        let (items, body) = deep_type_passed_on(n);
        counted_work("native", &items, &body, "types walked for counts").unwrap()
    };
    let (small, large) = (walks(50), walks(100));
    assert!(
        large - small < 50.0,
        "100 functions passing on a deep type walked {large:.0} types, 50 walked {small:.0}"
    );
}

/// **Reading a list by index is linear in a program's element types.** Each
/// call asked every `list.get` in the program, one for each element type read,
/// whether it was one: the lowering's pass took four times the instructions per
/// body on a large test build as on a build. A table answers each call at once.
#[test]
fn reading_a_list_by_index_is_linear_in_its_element_types() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "callees compared for list reads",
        |n| {
            let items: String = (0..n)
                .map(|i| {
                    format!(
                        "struct E{i} {{\n    v: Int,\n}}\n\n\
                         fn read{i}(k: Int): Int {{\n    \
                         [E{i} {{ v: k }}, E{i} {{ v: k + 1 }}].get(1).map(fn(e) => e.v).withDefault(0)\n}}\n\n"
                    )
                })
                .collect();
            let sum = (0..n)
                .map(|i| format!("read{i}({i})"))
                .collect::<Vec<_>>()
                .join(" + ");
            let body = format!("    let _ = io.println(ctx, \"${{{sum}}}\").ignore();\n");
            Some(counted_work("native", &items, &body, "callees compared for list reads").unwrap())
        },
        100,
    );
}

/// `n` structs, each holding the one before it, an `Option` of the one before
/// that and a list of the one before that, deriving `Equal` and `Show`.
fn derived_chain(n: usize) -> (String, String) {
    let items: String = (0..n)
        .map(|i| {
            let fields = if i < 3 {
                String::from("    a: Int,\n    b: Str,\n")
            } else {
                format!(
                    "    a: S{},\n    b: Option<S{}>,\n    c: [S{}],\n",
                    i - 1,
                    i - 2,
                    i - 3
                )
            };
            format!("derive Equal, Show for S{i};\nstruct S{i} {{\n{fields}}}\n\n")
        })
        .collect();
    let body = format!(
        "    let x: Option<S{}> = .None;\n    let _ = io.println(ctx, x.show(ctx)).ignore();\n",
        n - 1
    );
    (items, body)
}

/// **Reference counting walks a chain of nested types once.** A type whose
/// first field nests past the classifier's depth bound and whose last is a
/// list is counted for certain, but the walk kept the bound's mark from the
/// first field, so the answer was never kept and every type in the chain was
/// walked again at each type above it: 6,755 walks at 24 types, 4.5 times
/// what 12 took.
///
/// Counted in the types walked.
#[test]
fn reference_counting_walks_a_chain_of_nested_types_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "planning the reference counts of a chain of nested derived types",
        |n| {
            let (items, body) = derived_chain(n);
            Some(counted_work("native", &items, &body, "types walked for counts").unwrap())
        },
        12,
    );
}

/// A struct of `n` fields, alternately `Int` and `Str`, that derives `Hash`
/// and is hashed.
fn wide_hashed_struct(n: usize) -> (String, String) {
    let types: Vec<&str> = (0..n)
        .map(|i| if i % 2 == 0 { "Int" } else { "Str" })
        .collect();
    let values: Vec<String> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("k + {i}")
            } else {
                String::from("s")
            }
        })
        .collect();
    let items = format!(
        "struct W({types});\n\nderive Hash for W;\n\n\
         fn make<C: Allocator>(ctx: C, k: Int): W {{\n    \
         let s = \"w\".repeat(ctx, k);\n    W({values})\n}}\n",
        types = types.join(", "),
        values = values.join(", "),
    );
    let body = String::from(
        "    let _ = io.println(ctx, \"${make(ctx, 1).hash() == make(ctx, 1).hash()}\").ignore();\n",
    );
    (items, body)
}

/// **Deriving `Hash` is linear in a struct's fields.** The hash threads one
/// accumulator through every field, and inlining a field's hash copied the
/// accumulator built so far: 0.55 B instructions in `middle` at 800 fields,
/// 3.8 times what 400 took.
///
/// Counted in the expression nodes deriving built, copies included.
#[test]
fn deriving_hash_is_linear_in_a_structs_fields() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "deriving a wide struct's hash",
        |n| {
            let (items, body) = wide_hashed_struct(n);
            counted_work("native", &items, &body, "derive nodes built")
        },
        400,
    );
}

/// A struct of `n` fields, alternately `Int` and `Str`, that derives
/// `FromJson` and is decoded from an object with every member.
fn wide_decoded_struct(n: usize) -> (String, String) {
    let fields: String = (0..n)
        .map(|i| format!("    f{i}: {},\n", if i % 2 == 0 { "Int" } else { "Str" }))
        .collect();
    let members: Vec<String> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("\\\"f{i}\\\":{i}")
            } else {
                format!("\\\"f{i}\\\":\\\"s\\\"")
            }
        })
        .collect();
    let items = format!(
        "from \"core/json\" import * as json;\n\
         from \"core/json\" import {{ DecodeError, FromJson, Json }};\n\n\
         derive FromJson for W;\nstruct W {{\n{fields}}}\n",
    );
    let body = format!(
        "    let doc = json.parse(ctx, \"{{{}}}\").withDefault(Json.Null);\n    \
         let w: Result<W, DecodeError> = json.decode(ctx, doc);\n    \
         let got = match (w) {{\n        .Ok(v) => v.f{last},\n        .Err(_) => 0 - 1,\n    }};\n    \
         let _ = io.println(ctx, \"${{got}}\").ignore();\n",
        members.join(","),
        last = (n - 1) / 2 * 2,
    );
    (items, body)
}

/// **Deriving `FromJson` is linear in a struct's fields.** Each field is one
/// member lookup and one decode, through helpers built once.
///
/// Counted in the expression nodes deriving built, helpers included.
#[test]
fn deriving_from_json_is_linear_in_a_structs_fields() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "deriving a wide struct's decoder",
        |n| {
            let (items, body) = wide_decoded_struct(n);
            counted_work("native", &items, &body, "derive nodes built")
        },
        200,
    );
}

/// A variant of `n` fields, alternately `Int` and `Str`, built and taken apart.
fn wide_variant(n: usize) -> (String, String) {
    let types: Vec<&str> = (0..n)
        .map(|i| if i % 2 == 0 { "Int" } else { "Str" })
        .collect();
    let values: Vec<String> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("k + {i}")
            } else {
                String::from("s")
            }
        })
        .collect();
    let names: Vec<String> = (0..n).map(|i| format!("a{i}")).collect();
    let summed: Vec<String> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("a{i}")
            } else {
                format!("a{i}.length()")
            }
        })
        .collect();
    let items = format!(
        "enum W {{\n    T({types}),\n    Empty,\n}}\n\n\
         derive Equal, Hash, Show, Ordered for W;\n\n\
         fn make<C: Allocator>(ctx: C, k: Int): W {{\n    \
         let s = \"w\".repeat(ctx, k);\n    .T({values})\n}}\n\n\
         fn sum(w: W): Int {{\n    match (w) {{\n        \
         .T({names}) => {summed},\n        .Empty => 0 - 1,\n    }}\n}}\n",
        types = types.join(", "),
        values = values.join(", "),
        names = names.join(", "),
        summed = summed.join(" + "),
    );
    let body = String::from(
        "    let (a, b) = (make(ctx, 1), make(ctx, 2));\n    \
         let _ = io.println(ctx, \"${sum(a)} ${a == b} ${a < b} ${a.hash() == b.hash()} ${a}\").ignore();\n",
    );
    (items, body)
}

/// **A debug build's emission is linear in a variant's fields.** Reading one
/// payload field typed every field in the variant, and building one scanned
/// back from each field for writes to its slot, so both were `n²`. Wide
/// variants took 2.7 B instructions at 1,600 fields, 2.9 times what 800 took.
#[test]
fn a_debug_builds_emission_is_linear_in_a_variants_fields() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    each_grows_linearly(
        "emitting a wide variant's functions",
        &["field types worked out", "ir operand lists read"],
        "native",
        wide_variant,
        1000,
    );
}

/// A body of `n` `let`s, each calling a function by a name no local has.
fn many_lets(n: usize) -> (String, String) {
    let lets: String = (0..n)
        .map(|i| format!("    let t{} = step(t{i}, {i});\n", i + 1))
        .collect();
    let items = format!(
        "fn step(a: Int, b: Int): Int {{\n    (a + b) % 1013\n}}\n\n\
         fn long(x: Int): Int {{\n    let t0 = x;\n{lets}    t{n}\n}}\n"
    );
    let body = String::from("    let _ = io.println(ctx, \"${long(2)}\").ignore();\n");
    (items, body)
}

/// **Checking a body is linear in its `let`s.** Looking a name up walked
/// every local in scope, and a name that is not a local, such as a function's,
/// walked all of them every time.
#[test]
fn checking_is_linear_in_a_bodys_lets() {
    grows_linearly(
        "checking a long body",
        |n| {
            let (items, body) = many_lets(n);
            counted_work("node", &items, &body, "locals compared in a lookup")
        },
        4000,
    );
}

/// `n` structs, each holding the three before it, so the last reaches the
/// first along a number of paths that grows exponentially with `n`. Functions
/// `main` doesn't call ask the last for each derived trait and put it in a
/// hole.
fn shared_parts(n: usize) -> (String, String) {
    let mut items = String::from("from \"core/json\" import { FromJson, ToJson };\n");
    for i in 0..n {
        let fields = if i < 3 {
            String::from("    a: Int,\n")
        } else {
            format!(
                "    a: S{},\n    b: Option<S{}>,\n    c: [S{}],\n",
                i - 1,
                i - 2,
                i - 3
            )
        };
        items.push_str(&format!(
            "\nstruct S{i} {{\n{fields}}}\n\n\
             derive Equal, Ordered, Show, Hash, ToJson, FromJson for S{i};\n"
        ));
    }
    let top = n - 1;
    for tr in ["Equal", "Ordered", "Show", "Hash", "ToJson", "FromJson"] {
        items.push_str(&format!(
            "\nfn has{tr}<T: {tr}>(x: Option<T>): Bool {{\n    match (x) {{\n        \
             .Some(_) => true,\n        .None => false,\n    }}\n}}\n\n\
             fn bound{tr}(): Bool {{\n    let none: Option<S{top}> = .None;\n    has{tr}(none)\n}}\n"
        ));
    }
    items.push_str(&format!(
        "\nfn render<C: Stdout>(ctx: C, x: S{top}): () {{\n    io.println(ctx, \"${{x}}\").ignore()\n}}\n"
    ));
    let body = String::from("    let _ = io.println(ctx, \"checked\").ignore();\n");
    (items, body)
}

/// **Checking a derive walks each type once.** Whether a type meets a derived
/// trait, or renders in a hole, is asked of its components, and of theirs.
/// Asked along every path, the work grew by half with each struct that holds
/// the three before it, so sixty of them never finished checking.
#[test]
fn checking_a_derive_walks_each_type_once() {
    grows_linearly(
        "checking structs that share their parts",
        |n| {
            let (items, body) = shared_parts(n);
            counted_work("node", &items, &body, "derived types walked")
        },
        30,
    );
}

/// `n` structs, each holding the three before it, the last with a field whose
/// `Show` is written by hand, and `main` showing and comparing one of the last.
fn shown_shared_parts(n: usize) -> (String, String) {
    let mut items = String::from(
        "struct H(Int);\n\nimpl Show for H {\n    \
         fn show<C: Allocator>(self, ctx: C): Str {\n        \"h\"\n    }\n}\n\n\
         derive Equal for H;\n",
    );
    let mut value = String::from("S2 { a: 1, b: \"b\" }");
    for i in 0..n {
        let z = if i == n - 1 { "    z: H,\n" } else { "" };
        let fields = if i < 3 {
            String::from("    a: Int,\n    b: Str,\n")
        } else {
            let zv = if z.is_empty() { "" } else { ", z: H(1)" };
            value = format!("S{i} {{ a: {value}, b: .None, c: []{zv} }}");
            format!(
                "    a: S{},\n    b: Option<S{}>,\n    c: [S{}],\n",
                i - 1,
                i - 2,
                i - 3
            )
        };
        items.push_str(&format!(
            "\nstruct S{i} {{\n{fields}{z}}}\n\nderive Equal, Show for S{i};\n"
        ));
    }
    let body = format!(
        "    let x = {value};\n    let _ = io.println(ctx, x.show(ctx)).ignore();\n    \
         let _ = io.println(ctx, \"${{x == x}}\").ignore();\n"
    );
    (items, body)
}

/// **Building a derive walks each type once.** A derived function's shape
/// key spelled out every path through the type's components, and whether a
/// type reaches a hand-written `impl` was asked along each of them, so a
/// chain of structs that each hold the three before them grew by half with
/// each struct, and sixty never finished building.
#[test]
fn building_a_derive_walks_each_type_once() {
    each_grows_linearly(
        "building structs that share their parts",
        &["derived types keyed", "derived types walked"],
        "native",
        shown_shared_parts,
        12,
    );
}

/// A file of `n` functions, each under a comment and holding two, unformatted.
fn commented_file(n: usize) -> String {
    (0..n)
        .map(|i| format!("// f{i} adds.\nfn f{i}(a:Int):Int{{\n  // inside {i}\n  a+{i} // beside {i}\n}}\n\n"))
        .collect()
}

/// **Formatting is linear in a file's comments.** Every lookup of the comments
/// above a token scanned the file's whole list, so a file of a few thousand
/// lines spent most of its formatting there.
#[test]
fn formatting_is_linear_in_a_files_comments() {
    grows_linearly(
        "formatting a long commented file",
        |n| {
            let scratch = Scratch::repo("profile-format");
            scratch.write("app/main.buri", &commented_file(n));
            let run = scratch.run_with_env(&["format", "app/main.buri"], &[("BURI_PROFILE", "1")]);
            run.ok();
            work_count(&run.all(), "comment entries examined")
        },
        2000,
    );
}

/// One block of `n` `let`s naming a field of a parameter, each read once.
fn field_lets(n: usize) -> (String, String) {
    let lets: String = (0..n)
        .map(|i| {
            let field = if i % 2 == 0 { "b" } else { "a" };
            format!(
                "    let v{i} = p.{field};\n    let t{} = (t{i} + v{i} * {}) % 1013;\n",
                i + 1,
                i % 7 + 1
            )
        })
        .collect();
    let items = format!(
        "struct P {{\n    a: Int,\n    b: Int,\n}}\n\n\
         fn long(p: P): Int {{\n    let t0 = 0;\n{lets}    t{n}\n}}\n"
    );
    let body =
        String::from("    let _ = io.println(ctx, \"${long(P { a: 3, b: 4 })}\").ignore();\n");
    (items, body)
}

/// **Forwarding field reads is linear in a body's `let`s.** Each forwarded
/// path was substituted by a walk of every later statement, and every nested
/// block walked its whole subtree again: 12 B instructions in `middle` at
/// 8,000 `let`s, 3.96 times what 4,000 took.
#[test]
fn forwarding_field_reads_is_linear_in_a_bodys_lets() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "forwarding a long body's field reads",
        |n| {
            let (items, body) = field_lets(n);
            counted_work("native", &items, &body, "forward nodes visited")
        },
        1000,
    );
}

/// One function whose body is a product of `n` factors, and binds no path.
fn long_product(n: usize) -> (String, String) {
    let factors: String = (0..n).map(|i| format!(" * {}", i % 7 + 2)).collect();
    let items = format!("fn product(x: Int): Int {{\n    x{factors}\n}}\n");
    let body = String::from("    let _ = io.println(ctx, \"${product(3)}\").ignore();\n");
    (items, body)
}

/// **Forwarding walks a body once before it forwards.** Hoisting a block's
/// leading `let`s took a walk of its own, ahead of the one that finds the
/// names a functional update is written over: each node was visited twice.
#[test]
fn forwarding_walks_a_body_once_before_it_forwards() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let visited = |n| {
        let (items, body) = long_product(n);
        counted_work("native", &items, &body, "forward nodes visited")
    };
    let (few, many) = (visited(10), visited(110));
    // Each factor is at most two nodes, its literal and its product.
    let per_factor = many.zip(few).map(|(m, f)| (m - f) / 100.0);
    assert!(
        per_factor.is_some_and(|v| v <= 2.0),
        "one visit of each node, not {per_factor:?}"
    );
}

/// One function of `n` capturing lambdas, each called.
fn many_lambdas(n: usize) -> (String, String) {
    let lambdas: String = (0..n)
        .map(|i| {
            format!(
                "    let k{i} = x + {i};\n    let f{i} = fn(y: Int): Int => (y * k{i}) % 1013;\n"
            )
        })
        .collect();
    let sums: String = (0..n)
        .map(|i| format!("    let t{} = (t{i} + f{i}({i})) % 100003;\n", i + 1))
        .collect();
    let items = format!("fn many(x: Int): Int {{\n{lambdas}    let t0 = 0;\n{sums}    t{n}\n}}\n");
    let body = String::from("    let _ = io.println(ctx, \"${many(2)}\").ignore();\n");
    (items, body)
}

/// **Closure conversion is linear in a function's lambdas.** Every lifted
/// lambda took a copy of its parent's whole table of locals, and every later
/// pass sized itself by it: 2.3 B instructions in `middle` at 4,000 lambdas,
/// 3 times what 2,000 took.
#[test]
fn closure_conversion_is_linear_in_a_functions_lambdas() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "lifting many lambdas out of one function",
        |n| {
            let (items, body) = many_lambdas(n);
            counted_work("native", &items, &body, "locals after closure conversion")
        },
        1000,
    );
}

/// **Lowering works out each type's machine shape once a function.** A body
/// of `n` `let`s asks for its few types at every node; twice the `let`s is the
/// same count.
#[test]
fn lowering_shapes_each_type_once_a_function() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let shaped = |n| {
        let (items, body) = long_body(n);
        counted_work("native", &items, &body, "types shaped for lowering")
    };
    let (small, large) = (shaped(200), shaped(400));
    assert_eq!(
        small, large,
        "200 lets shaped {small:?} types, 400 shaped {large:?}"
    );
}

/// **Making calls of known functions direct walks only bodies that call a
/// function value.** A program of `n` functions that call none is walked no
/// more at twice the functions.
#[test]
fn known_calls_walk_only_bodies_that_call_a_function_value() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let walked = |n| {
        let (items, body, _) = many_patched_holes(n);
        counted_work("native", &items, &body, "bodies walked for known calls")
    };
    let (small, large) = (walked(50), walked(100));
    assert_eq!(
        small, large,
        "50 functions walked {small:?} bodies, 100 walked {large:?}"
    );
}

/// **The rc plan reuses its buffers from one function to the next.** A
/// program of `n` functions of one size grows them no more often at twice
/// the functions: the scan's per-node buffers, and the locals a `let` binds
/// and a body consumes.
#[test]
fn the_rc_plan_reuses_its_buffers_across_functions() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let grown = |n| {
        let (items, body) = recursive_chain(n);
        counted_work("native", &items, &body, "rc buffers grown")
    };
    let (small, large) = (grown(50), grown(100));
    assert_eq!(
        small, large,
        "50 functions grew the buffers {small:?} times, 100 grew them {large:?}"
    );
}

/// **Taking locals apart keeps the paths of their reads in one buffer.** A
/// program of `n` functions of one size, each reading two fields of a record,
/// grows it no more often at twice the functions.
#[test]
fn taking_locals_apart_reuses_one_buffer_for_paths() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let grown = |n| {
        let (items, body) = field_reading_chain(n);
        counted_work("native", &items, &body, "split path buffers grown")
    };
    let (small, large) = (grown(50), grown(100));
    assert_eq!(
        small, large,
        "50 functions grew the buffer {small:?} times, 100 grew it {large:?}"
    );
}

/// `n` functions of one size, each reading two fields of a record, counting
/// down by calling itself and then calling the next.
fn field_reading_chain(n: usize) -> (String, String) {
    let funcs: String = (0..n)
        .map(|i| {
            let next = if i + 1 < n {
                format!("f{}(r, 1)", i + 1)
            } else {
                String::from("0")
            };
            format!("fn f{i}(r: P, k: Int): Int {{\n    if (k <= 0) {{ {next} }} else {{ f{i}(r, k - 1) + r.a.length() + r.b.length() }}\n}}\n\n")
        })
        .collect();
    let items = format!("struct P {{\n    a: Str,\n    b: Str,\n}}\n\n{funcs}");
    let body = String::from(
        "    let _ = io.println(ctx, \"${f0(P { a: \"x\", b: \"yy\" }, 1)}\").ignore();\n",
    );
    (items, body)
}

/// **Finding what a function consumes walks its body once.** A parameter
/// handed down a chain of `n` `let`s and returned costs no more walks at
/// twice the chain.
#[test]
fn finding_what_a_function_consumes_walks_its_body_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let walked = |n| {
        let (items, body) = let_chain(n);
        counted_work("native", &items, &body, "bodies walked for consuming uses")
    };
    let (small, large) = (walked(10), walked(20));
    assert_eq!(
        small, large,
        "a chain of 10 `let`s walked {small:?} bodies, 20 walked {large:?}"
    );
}

/// A function that hands its parameter down a chain of `n` `let`s and
/// returns the last, calling itself so it is not inlined.
fn let_chain(n: usize) -> (String, String) {
    let lets: String = (1..=n)
        .map(|i| format!("        let a{i} = a{};\n", i - 1))
        .collect();
    let items = format!(
        "fn pass(s: Str, k: Int): Str {{\n    if (k <= 0) {{\n        let a0 = s;\n{lets}        a{n}\n    }} else {{\n        pass(s, k - 1)\n    }}\n}}\n"
    );
    let body =
        String::from("    let _ = io.println(ctx, pass(\"tag\".repeat(ctx, 2), 3)).ignore();\n");
    (items, body)
}

/// `n` functions of one size, each counting down by calling itself and then
/// calling the next, so none is inlined and `main` stays the same size. Each
/// binds a `let` and borrows a string.
fn recursive_chain(n: usize) -> (String, String) {
    let items: String = (0..n)
        .map(|i| {
            let next = if i + 1 < n {
                format!("f{}(s, 1)", i + 1)
            } else {
                String::from("0")
            };
            format!("fn f{i}(s: Str, k: Int): Int {{\n    let j = k - 1;\n    if (k <= 0) {{ {next} }} else {{ f{i}(s, j) + 1 }}\n}}\n\n")
        })
        .collect();
    let body = String::from(
        "    let _ = io.println(ctx, \"${f0(\"tag\".repeat(ctx, 2), 1)}\").ignore();\n",
    );
    (items, body)
}

/// **Moving a map insert ahead of a match searches only bodies that call
/// one.** A program of `n` functions that insert into no map is searched no
/// more at twice the functions.
#[test]
fn moving_inserts_searches_only_bodies_that_call_one() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let searched = |n| {
        let (items, body, _) = many_patched_holes(n);
        counted_work("native", &items, &body, "bodies searched for inserts")
    };
    let (small, large) = (searched(50), searched(100));
    assert_eq!(
        small, large,
        "50 functions searched {small:?} bodies, 100 searched {large:?}"
    );
}

/// **Finding what a `Continue` hands on walks only bodies that jump.** A
/// program of `n` recursive functions, none ending in a tail call, walks no
/// more bodies for it at twice the functions.
#[test]
fn loop_variables_walk_only_bodies_that_jump() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let walked = |n| {
        let (items, body) = recursive_chain(n);
        counted_work("native", &items, &body, "bodies walked for loop variables")
    };
    let (small, large) = (walked(20), walked(40));
    assert_eq!(
        small, large,
        "20 functions walked {small:?} bodies, 40 walked {large:?}"
    );
}

/// A function that lists a field of a record it owns `n` times: `n` counts
/// taken, and no release of the same field after any of them.
fn many_field_copies(n: usize) -> (String, String) {
    let copies: Vec<String> = (0..n).map(|_| String::from("p.name")).collect();
    let items = format!(
        "struct P {{\n    name: Str,\n    n: Int,\n}}\n\n\
         fn copies(p: P): Int {{\n    let xs = [{}];\n    xs.length() + p.n\n}}\n",
        copies.join(", ")
    );
    let body = String::from(
        "    let _ = io.println(ctx, \"${copies(P { name: \"a\", n: 1 })}\").ignore();\n",
    );
    (items, body)
}

/// **Cancelling count pairs judges only what lies between a pair.** An
/// `incref` with no `decref` of the same counts after it is never a pair, so
/// nothing after it is judged, however many there are.
#[test]
fn cancelling_pairs_judges_only_between_a_pair() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let judged = |n| {
        let (items, body) = many_field_copies(n);
        counted_work("native", &items, &body, "instructions judged for pairs")
    };
    let (small, large) = (judged(100), judged(200));
    assert_eq!(
        small, large,
        "100 copies judged {small:?} instructions, 200 judged {large:?}"
    );
}

/// `n` functions, each folding two wide literals into its argument and
/// calling the next: stencils whose holes are mostly literals and calls, so
/// most of the emitter's work is patching them. Answers the source and what
/// `main` prints.
fn many_patched_holes(n: usize) -> (String, String, i64) {
    let mul = |i: usize| 1_099_511_627_000 + i as i64;
    let add = |i: usize| 281_474_976_710_000 + i as i64;
    let items: String = (0..n)
        .map(|i| {
            let next = if i + 1 < n {
                format!("w{}(r + {i})", i + 1)
            } else {
                String::from("r")
            };
            format!(
                "fn w{i}(x: Int): Int {{\n    let r = (x * {} + {}) % 1000003;\n    {next}\n}}\n",
                mul(i),
                add(i)
            )
        })
        .collect();
    let body = String::from("    let _ = io.println(ctx, \"${w0(7)}\").ignore();\n");
    let mut x = 7_i64;
    for i in 0..n {
        let r = (x * mul(i) + add(i)) % 1_000_003;
        x = if i + 1 < n { r + i as i64 } else { r };
    }
    (items, body, x)
}

/// **A program whose stencils are mostly holes runs right, and patches each
/// hole once.** A stencil's holes are patched in place as it is copied; the
/// count is of holes, which no load moves, so a hole patched twice shows here.
#[test]
fn a_program_of_many_patched_holes_runs_and_patches_linearly() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let patched = |n: usize| {
        let (items, body, printed) = many_patched_holes(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        let holes = work_count(&run.all(), "holes patched").unwrap_or_default();
        assert!(
            (2.0 * n as f64..=12.0 * n as f64).contains(&holes),
            "{n} functions of wide literals patched {holes} holes:\n{}",
            indent(&run.all())
        );
        Some(holes)
    };
    grows_linearly("patching many holes", patched, 200);
}

/// `buri lint //...` over a repository `write` fills in, answering the
/// profile's count of `work`.
fn linted(name: &str, write: impl Fn(&Scratch), work: &str) -> Option<f64> {
    let scratch = Scratch::repo(name);
    write(&scratch);
    let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    work_count(&run.all(), work)
}

/// **Lint finds a test's assertion without walking what it compares.** Each
/// test asserted on `chain()`, and lint, looking for an assertion the test
/// reaches, walked every function `chain()` calls before the `assert.equal`
/// beside it: `n` tests over a chain of `n` walked the square of `n` bodies.
#[test]
fn lint_finds_a_tests_assertion_without_walking_what_it_compares() {
    grows_linearly(
        "tests asserting on a chain of calls, walking bodies for assertions",
        |n| {
            let scratch = Scratch::repo("profile-assert-chain");
            let mut lib = String::from("export fn f0(): Int {\n    1\n}\n");
            for i in 1..n {
                lib.push_str(&format!(
                    "\nexport fn f{i}(): Int {{\n    f{}() + 1\n}}\n",
                    i - 1
                ));
            }
            scratch.write(
                "lib/chain/BUILD.buri",
                "library {\n    test {\n        sources: [\"test/chain.buri\"]\n    }\n}\n",
            );
            scratch.write("lib/chain/lib.buri", &lib);
            let mut tests = format!(
                "from \"core/testing/assert\" import * as assert;\n\
                 from \"//lib/chain\" import {{ f{} }};\n",
                n - 1
            );
            for i in 0..n {
                tests.push_str(&format!(
                    "\ntest \"chain {i}\" {{\n    assert.equal(f{}(), {n});\n}}\n",
                    n - 1
                ));
            }
            scratch.write("lib/chain/test/chain.buri", &tests);
            let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
            run.ok();
            assert!(
                !run.all().contains("test-missing-assertion"),
                "{}",
                indent(&run.all())
            );
            work_count(&run.all(), "bodies walked for assertions")
        },
        12,
    );
}

/// **Lint walks a helper the tests share once, not once a test.** Each test
/// called the top of a chain of helpers whose bottom asserts, and lint, asking
/// for each test whether it reaches an assertion, walked the whole chain again:
/// `n` tests over a chain of `n` walked the square of `n` bodies.
#[test]
fn lint_walks_a_helper_the_tests_share_once() {
    grows_linearly(
        "tests sharing a chain of helpers, walking bodies for assertions",
        |n| {
            let scratch = Scratch::repo("profile-assert-shared");
            scratch.write(
                "lib/chain/BUILD.buri",
                "library {\n    test {\n        sources: [\"test/chain.buri\"]\n    }\n}\n",
            );
            scratch.write("lib/chain/lib.buri", "export fn one(): Int {\n    1\n}\n");
            let mut tests = String::from(
                "from \"core/testing/assert\" import * as assert;\n\
                 from \"//lib/chain\" import { one };\n\
                 \nfn h0(): () {\n    assert.equal(one(), 1)\n}\n",
            );
            for i in 1..n {
                tests.push_str(&format!("\nfn h{i}(): () {{\n    h{}()\n}}\n", i - 1));
            }
            for i in 0..n {
                tests.push_str(&format!("\ntest \"shared {i}\" {{\n    h{}()\n}}\n", n - 1));
            }
            scratch.write("lib/chain/test/chain.buri", &tests);
            let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
            run.ok();
            assert!(
                !run.all().contains("test-missing-assertion"),
                "{}",
                indent(&run.all())
            );
            work_count(&run.all(), "bodies walked for assertions")
        },
        12,
    );
}

/// A chain of `n` libraries, each calling the one before it.
fn library_chain(scratch: &Scratch, n: usize) {
    for i in 0..n {
        let (deps, source) = match i.checked_sub(1) {
            Some(before) => (
                format!("    dependencies: [\"//lib/p{before}\"]\n"),
                format!(
                    "from \"//lib/p{before}\" import * as before;\n\n\
                     export fn total(): Int {{\n    before.total() + 1\n}}\n"
                ),
            ),
            None => (
                String::new(),
                String::from("export fn total(): Int {\n    1\n}\n"),
            ),
        };
        scratch.write(
            &format!("lib/p{i}/BUILD.buri"),
            &format!("library {{\n{deps}    visibility: [\"//visibility:public\"]\n}}\n"),
        );
        scratch.write(&format!("lib/p{i}/lib.buri"), &source);
    }
}

/// [`library_chain`], with a suite in each library.
fn tested_chain(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-tested-chain");
    library_chain(&scratch, n);
    for i in 0..n {
        let build = scratch.read(&format!("lib/p{i}/BUILD.buri"));
        let build = build.replacen(
            "library {\n",
            "library {\n    test {\n        sources: [\"test/total.buri\"]\n    }\n",
            1,
        );
        scratch.write(&format!("lib/p{i}/BUILD.buri"), &build);
        scratch.write(
            &format!("lib/p{i}/test/total.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\n\n\
                 test \"p{i}\" {{\n    assert.equal({i}, {i});\n}}\n"
            ),
        );
    }
    scratch
}

/// **A test run hashes each source once for its keys.** Every suite's two
/// keys, its verdict's and its build's, hashed the bytes of every source in
/// its closure, so a chain of libraries each with a suite hashed the square of
/// its length. A key now takes each source's digest, which a run works out
/// once.
#[test]
fn a_test_run_hashes_each_source_once_for_its_keys() {
    grows_linearly(
        "a chain of tested libraries, hashing sources for keys",
        |n| {
            let run = tested_chain(n).run_with_env(
                &["test", "//..."],
                &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
            );
            run.ok();
            assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
            work_count(&run.all(), "sources hashed for keys")
        },
        8,
    );
}

/// **A test run keys each rule once.** Every suite's two keys listed the
/// files of every rule in its closure and folded in each one's digest, so a
/// chain of libraries each with a suite did the square of its length in
/// lookups. Each rule's share of a key is now worked out once a run.
#[test]
fn a_test_run_keys_each_rule_once() {
    grows_linearly(
        "a chain of tested libraries, keying rules",
        |n| {
            let run = tested_chain(n).run_with_env(
                &["test", "//..."],
                &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
            );
            run.ok();
            assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
            work_count(&run.all(), "rules keyed")
        },
        8,
    );
}

/// **A test run on many threads keys each rule once, as one thread does.**
/// The suites' keys are taken side by side, and two of them reaching one rule
/// at the same moment each read, hashed and keyed it: on eight cores a warm
/// run of a large repository did three times the keying one thread did.
#[test]
fn a_test_run_on_many_threads_keys_each_rule_once() {
    let scratch = tested_chain(16);
    scratch.run(&["test", "//..."]).ok();
    // Warm runs, which do nothing but key.
    let counts = |threads: &str| {
        let run = scratch.run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", threads)],
        );
        run.ok();
        assert_eq!(run.tests_passed(), 16, "{}", indent(&run.all()));
        let all = run.all();
        ["rules keyed", "sources hashed for keys"].map(|work| work_count(&all, work))
    };
    let alone = counts("1");
    assert_eq!(counts("8"), alone, "rules keyed, sources hashed");
}

/// `n` libraries with a suite each, all depending on `//lib/wire`, whose
/// module the `proto` generator writes.
fn tested_over_generated(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-tested-over-generated");
    scratch.write(
        "lib/wire/BUILD.buri",
        "library {\n    generators: [{ tool: \"proto\", inputs: [\"point.proto\"] }]\n\n    \
         visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/wire/point.proto",
        "edition = \"2026\";\n\npackage wire.v1;\n\nmessage Point {\n  int32 x = 1;\n}\n",
    );
    scratch.write(
        "lib/wire/lib.buri",
        "from \"//lib/wire/point.proto\" export { defaultPoint, Point };\n",
    );
    for i in 0..n {
        scratch.write(
            &format!("lib/p{i}/BUILD.buri"),
            "library {\n    dependencies: [\"//lib/wire\"]\n\n    \
             test {\n        sources: [\"test/point.buri\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/p{i}/lib.buri"),
            "export fn one(): Int {\n    1\n}\n",
        );
        scratch.write(
            &format!("lib/p{i}/test/point.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\n\
                 from \"//lib/wire\" import {{ defaultPoint, Point }};\n\n\
                 test \"p{i}\" {{\n    assert.equal(defaultPoint(), Point {{ x: .None }});\n}}\n"
            ),
        );
    }
    scratch
}

/// **A test run hashes a generated module once, however many suites reach
/// it.** Every suite's keys folded in the whole text of each generated module
/// in its closure, so a warm run of a repository whose suites share a
/// generated codec hashed it twice a suite.
#[test]
fn a_test_run_hashes_a_generated_module_once() {
    let hashed = |n: usize| {
        let run = tested_over_generated(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
        work_count(&run.all(), "generated modules hashed")
    };
    assert_eq!(hashed(8), hashed(2), "generated modules hashed");
}

/// `n` libraries with a suite each over `//lib/words`, which the repository's
/// own tool `//tools/words` generates for. The tool's files are read by no
/// rule the suites' keys cover, so each suite records them with their digests.
fn tested_over_a_repository_tool(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-tested-over-a-repository-tool");
    write_repository_tool(&scratch);
    for i in 0..n {
        scratch.write(
            &format!("lib/p{i}/BUILD.buri"),
            "library {\n    dependencies: [\"//lib/words\"]\n\n    \
             test {\n        sources: [\"test/count.buri\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/p{i}/lib.buri"),
            "export fn one(): Int {\n    1\n}\n",
        );
        scratch.write(
            &format!("lib/p{i}/test/count.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\n\
                 from \"//lib/words\" import {{ COUNT }};\n\n\
                 test \"p{i}\" {{\n    assert.equal(COUNT, 2);\n}}\n"
            ),
        );
    }
    scratch
}

/// `//tools/words`, a repository tool, and `//lib/words`, which it generates
/// for.
fn write_repository_tool(scratch: &Scratch) {
    scratch.write("tools/words/BUILD.buri", "tool {\n    generate {}\n}\n");
    scratch.write(
        "tools/words/tool.buri",
        "from \"core/tool\" import { Generated, GenerateRequest };\n\
         from \"platform/effect\" import { Allocator };\n\n\
         export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {\n    \
         Generated { modules: [], diagnostics: [], needs: [] }\n}\n",
    );
    scratch.write(
        "lib/words/BUILD.buri",
        "library {\n    generators: [{ tool: \"//tools/words\", inputs: [\"words.txt\"] }]\n\n    \
         visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/words/words.txt", "apple\npear\n");
    scratch.write("lib/words/lib.buri", "export let COUNT: Int = 2;\n");
}

/// One suite over `//lib/words` whose library also depends on `n` libraries
/// it never imports.
fn one_suite_over_many_libraries(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-one-suite-over-many-libraries");
    write_repository_tool(&scratch);
    let mut dependencies = vec!["\"//lib/words\"".to_string()];
    for i in 0..n {
        scratch.write(
            &format!("lib/q{i}/BUILD.buri"),
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        scratch.write(
            &format!("lib/q{i}/lib.buri"),
            "export fn one(): Int {\n    1\n}\n",
        );
        dependencies.push(format!("\"//lib/q{i}\""));
    }
    scratch.write(
        "lib/t/BUILD.buri",
        &format!(
            "library {{\n    dependencies: [{}]\n\n    \
             test {{\n        sources: [\"test/count.buri\"]\n    }}\n}}\n",
            dependencies.join(", ")
        ),
    );
    scratch.write("lib/t/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write(
        "lib/t/test/count.buri",
        "from \"core/testing/assert\" import * as assert;\n\
         from \"//lib/words\" import { COUNT };\n\n\
         test \"t\" {\n    assert.equal(COUNT, 2);\n}\n",
    );
    scratch
}

/// **A test run reads a file its suites record once, however many suites
/// record it.** Each suite over a repository tool's generator records the
/// tool's files with their digests, and each suite read and hashed them
/// again.
#[test]
fn a_test_run_digests_a_recorded_read_once() {
    let digested = |n: usize| {
        let run = tested_over_a_repository_tool(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
        work_count(&run.all(), "recorded reads digested")
    };
    assert_eq!(digested(8), digested(2), "recorded reads digested");
}

/// **Whether a suite's read is one its key covers is one lookup, however many
/// libraries the suite depends on.** A file no rule lists, such as a
/// repository tool's source, was looked for in every library's files in turn.
#[test]
fn a_suites_read_is_looked_up_once() {
    let looked_up = |n: usize| {
        let run = one_suite_over_many_libraries(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
        work_count(&run.all(), "read paths looked up")
    };
    let few = looked_up(2);
    assert!(few > Some(0.0), "no read was looked up");
    assert_eq!(looked_up(8), few, "read paths looked up");
}

/// A suite over a library of `n` modules besides its `lib.buri`.
fn one_suite_over_a_library_of(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-one-suite-over-a-library-of-many-files");
    let mut imports = String::new();
    let mut sum = Vec::new();
    for i in 0..n {
        scratch.write(
            &format!("lib/many/m{i}.buri"),
            &format!("export fn one{i}(): Int {{\n    1\n}}\n"),
        );
        imports.push_str(&format!(
            "from \"//lib/many/m{i}.buri\" import {{ one{i} }};\n"
        ));
        sum.push(format!("one{i}()"));
    }
    let sources: Vec<String> = (0..n).map(|i| format!("\"m{i}.buri\"")).collect();
    scratch.write(
        "lib/many/BUILD.buri",
        &format!(
            "library {{\n    sources: [\"lib.buri\", {}]\n    \
             visibility: [\"//visibility:public\"]\n}}\n",
            sources.join(", ")
        ),
    );
    scratch.write(
        "lib/many/lib.buri",
        &format!(
            "{imports}\nexport fn count(): Int {{\n    {}\n}}\n",
            sum.join(" + ")
        ),
    );
    scratch.write(
        "lib/t/BUILD.buri",
        "library {\n    dependencies: [\"//lib/many\"]\n\n    \
         test {\n        sources: [\"test/count.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/t/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write(
        "lib/t/test/count.buri",
        &format!(
            "from \"core/testing/assert\" import * as assert;\n\
             from \"//lib/many\" import {{ count }};\n\n\
             test \"t\" {{\n    assert.equal(count(), {n});\n}}\n"
        ),
    );
    scratch
}

/// **A test run reads a package's rules once for the files of it a load
/// read, however many there are.** Each file read the rules of its package
/// again.
#[test]
fn a_package_s_rules_are_read_once_however_many_of_its_files_are_read() {
    let read = |n: usize| {
        let run = one_suite_over_a_library_of(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
        work_count(&run.all(), "package rules read for reads")
    };
    let few = read(2);
    assert!(few > Some(0.0), "no package's rules were read");
    assert_eq!(read(8), few, "package rules read for reads");
}

/// **A test run looks a generating rule's files up once, however many suites
/// read its code.** Each suite's record of its reads looked every file the
/// rule's code was worked out from up among its rules' files again.
#[test]
fn a_test_run_looks_a_generating_rule_s_files_up_once() {
    let looked_up = |n: usize| {
        let run = tested_over_a_repository_tool(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
        work_count(&run.all(), "generated reads looked up")
    };
    let few = looked_up(2);
    assert!(few > Some(0.0), "no generated read was looked up");
    assert_eq!(looked_up(8), few, "generated reads looked up");
}

/// **Editing a library a generator's tool depends on runs every suite over
/// the generated code again**, the one that depends on the library too and
/// the one that doesn't. Until then both are served from the cache.
#[test]
fn an_edit_to_a_generator_s_library_runs_the_suites_over_its_code_again() {
    let scratch = Scratch::repo("profile-generator-library-edit");
    write_repository_tool(&scratch);
    scratch.write(
        "tools/words/BUILD.buri",
        "tool {\n    dependencies: [\"//lib/helper\"]\n\n    generate {}\n}\n",
    );
    scratch.write(
        "lib/helper/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/helper/lib.buri", "export fn one(): Int {\n    1\n}\n");
    for (name, dependencies) in [
        ("a", "\"//lib/words\""),
        ("b", "\"//lib/words\", \"//lib/helper\""),
    ] {
        scratch.write(
            &format!("lib/{name}/BUILD.buri"),
            &format!(
                "library {{\n    dependencies: [{dependencies}]\n\n    \
                 test {{\n        sources: [\"test/count.buri\"]\n    }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{name}/lib.buri"),
            "export fn one(): Int {\n    1\n}\n",
        );
        scratch.write(
            &format!("lib/{name}/test/count.buri"),
            "from \"core/testing/assert\" import * as assert;\n\
             from \"//lib/words\" import { COUNT };\n\n\
             test \"count\" {\n    assert.equal(COUNT, 2);\n}\n",
        );
    }
    let run = || {
        let run = scratch.run(&["test", "//...", "--explain"]);
        run.ok();
        assert_eq!(run.tests_passed(), 2, "{}", indent(&run.all()));
        run
    };
    run();
    run()
        .says("cached test //lib/a")
        .says("cached test //lib/b");
    scratch.write("lib/helper/lib.buri", "export fn one(): Int {\n    2\n}\n");
    run()
        .says("run    test //lib/a")
        .says("run    test //lib/b");
}

/// **A test run walks a generating rule's files once, however many suites
/// read its code.** Each suite's record of its reads walked the rule, its
/// inputs and its tool's files over again.
#[test]
fn a_test_run_walks_a_generating_rule_once() {
    let walked = |n: usize| {
        let run = tested_over_a_repository_tool(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
        work_count(&run.all(), "generated code's files walked")
    };
    let few = walked(2);
    assert!(few > Some(0.0), "no generating rule was walked");
    assert_eq!(walked(8), few, "generated code's files walked");
}

/// **A source's program text is about as long as the source.** A suite's key
/// reads each source's tokens rather than its bytes, and spelling out every
/// keyword and punctuator with an eight-byte length made that text over four
/// times the source it came from.
#[test]
fn a_program_text_is_about_as_long_as_its_source() {
    let line = "export fn f(): Int { 1 + 2 + 3 }\n";
    let keyed = |n: usize| {
        let scratch = Scratch::repo("profile-program-text");
        scratch.write(
            "lib/sums/BUILD.buri",
            "library {\n    test {\n        sources: [\"test/sums.buri\"]\n    }\n}\n",
        );
        let source: String = (0..n)
            .map(|i| line.replace("f(", &format!("f{i}(")))
            .collect();
        scratch.write("lib/sums/lib.buri", &source);
        scratch.write(
            "lib/sums/test/sums.buri",
            "from \"core/testing/assert\" import * as assert;\n\
             from \"//lib/sums\" import { f0 };\n\n\
             test \"f0\" {\n    assert.equal(f0(), 6);\n}\n",
        );
        let run = scratch.run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        let keyed = work_count(&run.all(), "program bytes keyed").unwrap_or_default();
        (keyed, source.len() as f64)
    };
    let ((small, small_source), (large, large_source)) = (keyed(20), keyed(60));
    let (program, source) = (large - small, large_source - small_source);
    assert!(
        program < 2.0 * source,
        "40 lines of {source} bytes added {program} bytes of program text"
    );
}

/// `n` libraries with a suite each, every one of them dropping a record of
/// lists that `//lib/row` declares.
fn rows_dropped(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-rows-dropped");
    scratch.write(
        "lib/row/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/row/lib.buri",
        "export struct Row {\n    export names: [Str],\n    export groups: [[Str]],\n}\n",
    );
    for i in 0..n {
        scratch.write(
            &format!("lib/p{i}/BUILD.buri"),
            "library {\n    dependencies: [\"//lib/row\"]\n    \
             test {\n        sources: [\"test/width.buri\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/p{i}/lib.buri"),
            &format!(
                "from \"//lib/row\" import {{ Row }};\n\n\
                 export fn width(row: Row): Int {{\n    \
                 row.names.length() + row.groups.length() + {i}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/p{i}/test/width.buri"),
            &format!(
                "from \"//lib/p{i}\" import * as p;\n\
                 from \"//lib/row\" import {{ Row }};\n\
                 from \"core/testing/assert\" import * as assert;\n\n\
                 test \"p{i}\" {{\n    \
                 let row = Row {{ names: [\"a\", \"b\"], groups: [[\"c\"], [\"d\", \"e\"]] }};\n    \
                 assert.equal(p.width(row), {});\n}}\n",
                4 + i
            ),
        );
    }
    scratch
}

/// **The glue every unit drops a type with is emitted once a run.** Drop and
/// copy glue is a weak symbol every unit that needs it defines, and each unit
/// emitted it again: a test run of `n` suites over one record emitted its glue
/// in every unit of every suite. The run now emits each body once and lays it
/// out again wherever it's needed, so twice the suites emit no more glue.
#[test]
fn a_test_run_emits_the_glue_its_units_share_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let glue = |n: usize| {
        let run = rows_dropped(n).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        assert_eq!(run.tests_passed(), n, "{}", indent(&run.all()));
        work_count(&run.all(), "glue bodies emitted").unwrap()
    };
    let (few, many) = (glue(4), glue(8));
    assert!(few > 0.0, "4 suites dropping a record emitted no glue");
    assert_eq!(
        many, few,
        "8 suites dropping one record emitted {many} glue bodies, against {few} for 4"
    );
}

/// `n` programs, every one of them handing a context to `//lib/walk`'s helper,
/// which only passes it on.
fn contexts_handed_on(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-contexts-handed-on");
    scratch.write(
        "lib/walk/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/walk/lib.buri",
        "from \"platform/effect\" import { Allocator };\n\n\
         export fn doubled<C: Allocator>(ctx: C, xs: [Int]): [Int] {\n    \
         xs.map(ctx, fn(x) => x * 2)\n}\n",
    );
    for i in 0..n {
        scratch.write(
            &format!("app{i}/BUILD.buri"),
            "binary {\n    dependencies: [\"//lib/walk\"]\n    \
             outputs: [{ platform: \"node\" }]\n}\n",
        );
        scratch.write(
            &format!("app{i}/main.buri"),
            &format!(
                "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
                 from \"node\" import {{ NodeHost }};\n\
                 from \"core/io\" import * as io;\n\
                 from \"//lib/walk\" import * as walk;\n\n\
                 export fn main(host: NodeHost): Result<(), Str> {{\n    \
                 let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
                 let _ = io.println(ctx, \"${{walk.doubled(ctx, [{i}]).length()}}\").ignore();\n    \
                 .Ok(())\n}}\n"
            ),
        );
    }
    scratch
}

/// **A build reads each function for erasable type parameters once.** Every
/// program read the body of every generic function it reached for which type
/// parameters it only hands on (`erase.rs`), so `n` programs over one library
/// read its helper, and the standard library's, `n` times. The programs built
/// from one compilation now share what a body says, so twice the programs
/// read no more.
#[test]
fn a_build_reads_each_function_for_erasure_once() {
    let read = |n: usize| {
        let run = contexts_handed_on(n).run_with_env(
            &["build", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        work_count(&run.all(), "functions read for erasure").unwrap()
    };
    let (few, many) = (read(2), read(4));
    assert!(
        few > 0.0,
        "2 programs handing on a context read no function"
    );
    assert_eq!(
        many, few,
        "4 programs handing on one context read {many} functions, against {few} for 2"
    );
}

/// **A function's runtime key is spelled once, not per instance.** Every
/// instance of a function spelled its runtime key, two allocations, to see
/// whether a JavaScript engine answers it, so `n` instances of one generic
/// function spelled it `n` times. The answer is now kept per declaration.
#[test]
fn a_runtime_key_is_spelled_once_per_function() {
    let spelled = |n: usize| {
        let items: String = (0..n)
            .map(|i| format!("struct S{i} {{\n    v: Int,\n}}\n\n"))
            .chain(std::iter::once(String::from(
                "fn id<T>(x: T): T {\n    x\n}\n",
            )))
            .collect();
        let body: String = (0..n)
            .map(|i| format!("    let _ = id(S{i} {{ v: {i} }});\n"))
            .collect();
        counted_work("node", &items, &body, "runtime keys spelled").unwrap()
    };
    let (few, many) = (spelled(8), spelled(16));
    assert_eq!(
        many, few,
        "16 instances of one function spelled {many} runtime keys, against {few} for 8"
    );
}

/// **Linting checks each library once.** `buri lint` analysed every target on
/// its own, so a library was checked again for every target that depends on
/// it: a chain of 200 libraries took 24.8 B instructions to lint, against 2.4 B
/// to build.
#[test]
fn linting_checks_each_library_once() {
    grows_linearly(
        "checking a chain of libraries for lint",
        |n| {
            linted(
                "profile-lint-chain",
                |s| library_chain(s, n),
                "bodies checked",
            )
        },
        60,
    );
}

/// `buri <args>` over a chain of `n` libraries, cold and then warm: how much
/// of the build graph the two runs walked (`graph work` in the profile).
///
/// A count rather than instructions: instructions outside the compiler's
/// phases are mostly the kernel opening files, and under load they swung by a
/// third from run to run, which a growth bound can't tell from a quadratic.
fn graph_work(name: &str, n: usize, args: &[&str]) -> Option<f64> {
    let scratch = Scratch::repo(name);
    library_chain(&scratch, n);
    let mut total = 0.0;
    for _ in 0..2 {
        let run = scratch.run_with_env(args, &[("BURI_PROFILE", "1")]);
        run.ok();
        let all = run.all();
        let line = all.lines().find(|l| l.starts_with("graph work "))?;
        total += line
            .trim_start_matches("graph work ")
            .trim()
            .parse::<f64>()
            .ok()?;
    }
    (total > 0.0).then_some(total)
}

/// **A command walks the build graph once.** Each target walked its closure
/// from scratch, each library's check key folded every library below it, and
/// `buri lint` re-read dependency edges per target, so a chain of 800
/// libraries spent 11.7 B instructions outside the compiler to lint, against
/// 1.8 B at 200.
#[test]
fn linting_a_chain_of_libraries_walks_the_graph_once() {
    grows_linearly(
        "the build graph a lint of a chain of libraries walks",
        |n| graph_work("profile-lint-graph", n, &["lint", "//..."]),
        150,
    );
}

/// The same for `buri build`, which keys every library's check.
#[test]
fn building_a_chain_of_libraries_walks_the_graph_once() {
    grows_linearly(
        "the build graph a build of a chain of libraries walks",
        |n| graph_work("profile-build-graph", n, &["build", "//..."]),
        150,
    );
}

/// **A cold build loads and checks each library once.** `buri build //...`
/// checked every library over its whole closure, so a chain loaded and checked
/// its first library once per library after it: 3.6 times the work per
/// doubling at 100 libraries.
///
/// Counted in modules loaded and in bodies checked, which no load can move.
#[test]
fn a_cold_build_of_a_chain_of_libraries_checks_each_once() {
    let cold = |n: usize| {
        let scratch = Scratch::repo("profile-build-chain");
        library_chain(&scratch, n);
        let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        run.all()
    };
    let loaded = |all: &str| {
        let line = all.lines().find(|l| l.starts_with("modules loaded "))?;
        line.trim_start_matches("modules loaded ")
            .trim()
            .parse::<f64>()
            .ok()
    };
    grows_linearly(
        "a cold build of a chain of libraries, loading",
        |n| loaded(&cold(n)),
        100,
    );
    grows_linearly(
        "a cold build of a chain of libraries, checking",
        |n| work_count(&cold(n), "bodies checked"),
        100,
    );
}

/// **A build that lints loads each module once.** Under `check_during_build`,
/// the catalogue loaded and checked every library the build had just checked a
/// second time. A cold build of libraries with test suites loads each of their
/// modules, and each test source, exactly once.
#[test]
fn a_build_that_lints_loads_each_module_once() {
    let scratch = Scratch::repo("profile-build-lints-once");
    scratch.write("REPO.buri", "lint {\n    check_during_build: true\n}\n");
    library_chain(&scratch, 4);
    for i in 0..4_usize {
        scratch.write(
            &format!("lib/p{i}/BUILD.buri"),
            &format!(
                "library {{\n{}    visibility: [\"//visibility:public\"]\n\n    \
                 test {{\n        sources: [\"test/p{i}.buri\"]\n    }}\n}}\n",
                i.checked_sub(1)
                    .map(|b| format!("    dependencies: [\"//lib/p{b}\"]\n"))
                    .unwrap_or_default()
            ),
        );
        scratch.write(
            &format!("lib/p{i}/test/p{i}.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\n\
                 from \"//lib/p{i}\" import {{ total }};\n\n\
                 test \"counts\" {{\n    assert.equal(total(), {});\n}}\n",
                i + 1
            ),
        );
    }
    let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(
        modules_loaded(&run.all()),
        Some(8),
        "{}",
        indent(&run.all())
    );
}

/// A library of `n` types, each with a method and a function that builds one.
fn many_declarations(scratch: &Scratch, n: usize) {
    let items: String = (0..n)
        .map(|i| {
            format!(
                "struct R{i} {{\n    a: Int,\n}}\n\n\
                 impl R{i} {{\n    fn get(self): Int {{\n        self.a\n    }}\n}}\n\n\
                 export fn use{i}(x: Int): Int {{\n    R{i} {{ a: x }}.get()\n}}\n\n"
            )
        })
        .collect();
    scratch.write(
        "lib/big/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/big/lib.buri", &items);
}

/// **The lint rules are linear in the length of a file.** The type census
/// asked every type a module declares about every identifier in it: a file of
/// 1,000 types took 1.5 B instructions to lint, three times what 500 took.
#[test]
fn the_lint_rules_are_linear_in_a_files_length() {
    grows_linearly(
        "the lint rules over one long file",
        |n| {
            linted(
                "profile-lint-long-file",
                |s| many_declarations(s, n),
                "declarations compared with an identifier",
            )
        },
        400,
    );
}

/// **`unused-context` is linear in its findings.** Each finding's fix walked
/// every body in the package for call sites: a file of 4,000 functions that
/// never read their `ctx` took 6.5 B instructions to lint.
#[test]
fn unused_context_is_linear_in_its_findings() {
    let linted = |n: usize| {
        let scratch = Scratch::repo("profile-lint-unused-contexts");
        let items: String = (0..n)
            .map(|i| format!("fn p{i}<C: Allocator>(ctx: C, x: Int): Int {{\n    x * {i}\n}}\n\n"))
            .collect();
        let calls: Vec<String> = (0..n).map(|i| format!("p{i}(ctx, {i})")).collect();
        scratch.write(
            "app/BUILD.buri",
            "binary {\n    outputs: [\n        { platform: \"node\" },\n    ]\n}\n",
        );
        scratch.write(
            "app/main.buri",
            &format!(
                "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
                 from \"node\" import {{ NodeHost }};\n\
                 from \"core/io\" import * as io;\n\n{items}\
                 fn total<C: Allocator>(ctx: C): Int {{\n    {}\n}}\n\n\
                 export fn main(host: NodeHost): Result<(), Str> {{\n    \
                 let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
                 io.println(ctx, \"${{total(ctx)}}\").mapErr(fn(_e) => \"no stdout\")\n}}\n",
                calls.join(" +\n        ")
            ),
        );
        let run = scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
        run.exits(1);
        assert_eq!(
            run.all().matches("[unused-context]").count(),
            n,
            "{}",
            indent(&run.all())
        );
        work_count(&run.all(), "nodes walked for call sites")
    };
    grows_linearly("unused-context over one file", linted, 500);
}

/// A library of `n` functions, each with a context bound its body never uses.
fn unused_bounds(scratch: &Scratch, n: usize) {
    let items: String = (0..n)
        .map(|i| format!("export fn p{i}<C: Allocator>(ctx: C, x: Int): Int {{\n    let _ = ctx;\n    x * {i}\n}}\n\n"))
        .collect();
    scratch.write(
        "lib/big/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/big/lib.buri",
        &format!("from \"platform/effect\" import {{ Allocator }};\n\n{items}"),
    );
}

/// **The language server publishes a file's findings in time linear in how
/// many it has.** Each finding's range was counted from the top of the file and
/// compared with every finding before it: a file with 4,000 took 26 B
/// instructions a keystroke.
#[test]
fn publishing_a_files_findings_is_linear_in_how_many_it_has() {
    let published = |n: usize| {
        let scratch = Scratch::repo("profile-lsp-findings");
        unused_bounds(&scratch, n);
        let uri = format!("file://{}", scratch.path("lib/big/lib.buri").display());
        let root = format!("file://{}", scratch.root.display());
        let session: String = [
            format!(r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"rootUri":"{root}","capabilities":{{}}}}}}"#),
            r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#.to_string(),
            format!(r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/diagnostic","params":{{"textDocument":{{"uri":"{uri}"}}}}}}"#),
            r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#.to_string(),
            r#"{"jsonrpc":"2.0","method":"exit"}"#.to_string(),
        ]
        .iter()
        .map(|m| format!("Content-Length: {}\r\n\r\n{m}", m.len()))
        .collect();
        let run =
            scratch.run_with_stdin_and_env(&["lsp"], session.as_bytes(), &[("BURI_PROFILE", "1")]);
        assert_eq!(
            run.stdout
                .matches("\"code\":\"unused-context-bound\"")
                .count(),
            n,
            "{}",
            indent(&run.stdout)
        );
        run.stderr
    };
    let (small, large) = (published(200), published(400));
    for work in ["bytes walked to a position", "findings keyed"] {
        let count = |n| work_count(if n == 200 { &small } else { &large }, work);
        grows_linearly(
            &format!("publishing one file's findings, {work}"),
            count,
            200,
        );
    }
}

/// **A `format --check` of an unchanged tree formats nothing.** It formatted
/// every file on one core every run: 1.3–1.5 s for #259's 8 MB. Each file's
/// answer is kept under its bytes.
#[test]
fn a_second_format_check_formats_no_file() {
    let scratch = Scratch::repo("profile-format-check");
    library_chain(&scratch, 20);
    scratch.write(
        "README.md",
        "# Notes\n\n```buri\nfn three(): Int {\n    3\n}\n```\n",
    );
    let formatted = |all: &str| -> Option<u64> {
        let line = all.lines().find(|l| l.starts_with("files formatted "))?;
        line.trim_start_matches("files formatted ")
            .trim()
            .parse()
            .ok()
    };
    let check = || scratch.run_with_env(&["format", "--check"], &[("BURI_PROFILE", "1")]);
    let cold = check();
    cold.ok();
    assert_eq!(formatted(&cold.all()), Some(42), "{}", indent(&cold.all()));
    let warm = check();
    warm.ok();
    assert_eq!(formatted(&warm.all()), Some(0), "{}", indent(&warm.all()));
}

/// The modules a `BURI_PROFILE=1` run loaded (`modules loaded` in the report).
fn modules_loaded(all: &str) -> Option<u64> {
    let line = all.lines().find(|l| l.starts_with("modules loaded "))?;
    line.trim_start_matches("modules loaded ")
        .trim()
        .parse()
        .ok()
}

/// **A native build with nothing to do loads nothing.** It used to check,
/// monomorphize, lower and emit the whole program before finding every unit
/// and the link cached: 0.42 s for #253's 160 libraries, against 0.03 s for
/// the same program on node.
#[test]
fn a_warm_native_build_loads_no_module() {
    let scratch = Scratch::repo("profile-warm-native");
    library_chain(&scratch, 3);
    scratch.write(
        "app/BUILD.buri",
        &format!(
            "binary {{\n    dependencies: [\"//lib/p2\"]\n    outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
            host_variant()
        ),
    );
    scratch.write(
        "app/main.buri",
        "from \"core/io\" import * as io;\n\
         from \"native\" import { NativeHost };\n\
         from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"//lib/p2\" import { total };\n\n\
         export fn main(host: NativeHost): Result<(), Str> {\n    \
         let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n    \
         io.println(ctx, \"${total()}\").mapErr(fn(_e) => \"stdout\")\n}\n",
    );
    let build = || scratch.run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")]);
    let cold = build();
    cold.ok();
    assert!(
        modules_loaded(&cold.all()).is_some_and(|n| n > 0),
        "{}",
        indent(&cold.all())
    );
    let warm = build();
    warm.ok().says("cached");
    assert_eq!(
        modules_loaded(&warm.all()),
        Some(0),
        "{}",
        indent(&warm.all())
    );
}

/// The build files a `BURI_PROFILE=1` run of `buri gen` worked out rather than
/// recalled (`build files worked out` in the report).
fn build_files_worked_out(all: &str) -> Option<u64> {
    let line = all
        .lines()
        .find(|l| l.starts_with("build files worked out "))?;
    line.trim_start_matches("build files worked out ")
        .trim()
        .parse()
        .ok()
}

/// **A `gen --check` of an unchanged tree works out no build file.** It
/// checked every package again, on one core, every run: 7–9 s for #260's
/// 8 MB. Each package's answer is kept under what it read.
#[test]
fn a_second_gen_check_works_out_no_build_file() {
    let scratch = Scratch::repo("profile-gen-check");
    library_chain(&scratch, 20);
    let check = || scratch.run_with_env(&["gen", "--check"], &[("BURI_PROFILE", "1")]);
    let cold = check();
    cold.ok();
    assert_eq!(
        build_files_worked_out(&cold.all()),
        Some(20),
        "{}",
        indent(&cold.all())
    );
    assert!(
        modules_loaded(&cold.all()).is_some_and(|n| n > 0),
        "{}",
        indent(&cold.all())
    );
    let warm = check();
    warm.ok();
    assert_eq!(
        build_files_worked_out(&warm.all()),
        Some(0),
        "{}",
        indent(&warm.all())
    );
    assert_eq!(
        modules_loaded(&warm.all()),
        Some(0),
        "{}",
        indent(&warm.all())
    );
}

/// The targets a `BURI_PROFILE=1` run of `buri lint` analysed rather than
/// recalled (`targets linted` in the report).
fn targets_linted(all: &str) -> Option<u64> {
    let line = all.lines().find(|l| l.starts_with("targets linted "))?;
    line.trim_start_matches("targets linted ")
        .trim()
        .parse()
        .ok()
}

/// **A second lint analyses no target, and neither does a stray file.**
/// `unused-source` reads a package's directory, so its answer is asked again on
/// every run rather than remembered. That is a walk of each package, and
/// nothing is loaded or analysed for a file appearing or going away
/// (buri-lang/buri#281).
#[test]
fn a_second_lint_analyses_no_target_and_a_stray_file_none_either() {
    let scratch = Scratch::repo("profile-lint-warm");
    library_chain(&scratch, 20);
    scratch.write(
        "lib/shapes/BUILD.buri",
        "library {\n    generators: [\n        { tool: \"json\", inputs: [\"square.schema.json\"] },\n    ]\n}\n",
    );
    scratch.write(
        "lib/shapes/square.schema.json",
        "{\n    \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n    \"title\": \"Square\",\n    \"type\": \"object\"\n}\n",
    );
    scratch.write(
        "lib/shapes/lib.buri",
        "from \"//lib/shapes/square.schema.json\" export { Square };\n",
    );
    let lint = || scratch.run_with_env(&["lint", "//..."], &[("BURI_PROFILE", "1")]);
    let counts = |all: &str| (targets_linted(all), modules_loaded(all));

    let cold = lint();
    cold.ok();
    assert_eq!(
        targets_linted(&cold.all()),
        Some(21),
        "{}",
        indent(&cold.all())
    );
    let warm = lint();
    warm.ok();
    assert_eq!(
        counts(&warm.all()),
        (Some(0), Some(0)),
        "{}",
        indent(&warm.all())
    );

    scratch.write("lib/shapes/stray.json", "{}\n");
    let stray = lint();
    stray
        .exits(1)
        .says("lib/shapes/stray.json belongs to no library or binary");
    assert_eq!(
        counts(&stray.all()),
        (Some(0), Some(0)),
        "{}",
        indent(&stray.all())
    );

    let _ = std::fs::remove_file(scratch.path("lib/shapes/stray.json"));
    let gone = lint();
    gone.ok();
    assert_eq!(
        counts(&gone.all()),
        (Some(0), Some(0)),
        "{}",
        indent(&gone.all())
    );
}

/// The same with a generator: a warm check runs no tool and works out
/// nothing, where a generator's key in a record once spoiled it.
#[test]
fn a_second_gen_check_runs_no_generator() {
    let source = tests_dir().join("repositories/cli/gen_check_remembers/repo");
    let scratch = Scratch::copy_of("profile-gen-check-generator", &source);
    let check = || scratch.run_with_env(&["gen", "--check"], &[("BURI_PROFILE", "1")]);
    let cold = check();
    cold.ok();
    assert_eq!(
        build_files_worked_out(&cold.all()),
        Some(5),
        "{}",
        indent(&cold.all())
    );
    let warm = check();
    warm.ok();
    // Only where the platform counts a process's children.
    if let Some(children) = warm
        .all()
        .lines()
        .find(|l| l.starts_with("child processes: "))
    {
        assert_eq!(
            children,
            "child processes: 0.000 s cpu",
            "{}",
            indent(&warm.all())
        );
    }
    assert_eq!(
        build_files_worked_out(&warm.all()),
        Some(0),
        "{}",
        indent(&warm.all())
    );
    assert_eq!(
        modules_loaded(&warm.all()),
        Some(0),
        "{}",
        indent(&warm.all())
    );
}

/// **A cold `gen --check` loads each library once.** It analysed every
/// package over its whole closure, so a chain loaded its first library once
/// per library after it.
#[test]
fn a_cold_gen_check_of_a_chain_of_libraries_loads_each_once() {
    let loaded = |n: usize| {
        let scratch = Scratch::repo("profile-gen-chain");
        library_chain(&scratch, n);
        let run = scratch.run_with_env(&["gen", "--check"], &[("BURI_PROFILE", "1")]);
        run.ok();
        modules_loaded(&run.all()).map(|m| m as f64)
    };
    grows_linearly(
        "a cold gen --check of a chain of libraries, loading",
        loaded,
        100,
    );
}

/// The graphs of what reads what a `BURI_PROFILE=1` run drew to extract
/// styles (`style graphs drawn` in the report).
fn style_graphs_drawn(all: &str) -> Option<u64> {
    let line = all.lines().find(|l| l.starts_with("style graphs drawn "))?;
    line.trim_start_matches("style graphs drawn ")
        .trim()
        .parse()
        .ok()
}

/// **A test build that imports nothing from `ui/` draws no style graph.**
/// A test that takes an allocator from `platform/effect/testing` loads
/// `ui/style` through it, and style extraction drew its graph over every
/// declaration the build reads, the standard library's included: 12 M of
/// `test/one-edit`'s instructions. No style such a program holds can reach a
/// node.
#[test]
fn a_test_build_that_imports_nothing_from_ui_draws_no_style_graph() {
    let scratch = repo();
    scratch.write(
        "lib/a/test/a.buri",
        "from \"//lib/a\" import { answer };\n\
         from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect\" import { Allocator };\n\
         from \"platform/effect/testing\" import { alloc };\n\n\
         test \"a answers in a list\" {\n    \
         let ctx = context {\n        Allocator: alloc(),\n    };\n    \
         assert.equal([answer()].map(ctx, fn(n) => n + 1), [43]);\n}\n",
    );
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    assert_eq!(
        style_graphs_drawn(&run.all()),
        Some(0),
        "{}",
        indent(&run.all())
    );
}

/// **A test build that gives a node a style draws the graph once, and the
/// style is its class.** The other side of
/// [`a_test_build_that_imports_nothing_from_ui_draws_no_style_graph`]: a
/// program that imports from `ui/` still has its styles extracted, and one
/// with no generic parameter a node reads past its result draws the graph
/// only once.
#[test]
fn a_test_build_that_styles_a_node_draws_the_style_graph_once() {
    let scratch = Scratch::repo("profile-styled");
    scratch.write(
        "lib/card/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/card.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/card/lib.buri",
        "from \"ui/node\" import * as ui;\n\
         from \"ui/node\" import { Node };\n\n\
         export fn card<C>(children: [Node<C>]): Node<C> {\n    \
         ui.stack({ styles: [.MinWidth(.Px(285))], children: children })\n}\n",
    );
    scratch.write(
        "lib/card/test/card.buri",
        "from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect\" import { Ui };\n\
         from \"platform/effect/testing\" import { headless, render, stylesheet };\n\
         from \"//lib/card\" import { card };\n\n\
         test \"a card's style is its class\" {\n    \
         let ctx = context {\n        Ui: headless(),\n    };\n    \
         let page = render(ctx, card([]));\n    \
         assert.equal(page.markup(), \"e 0 class:minw-285\");\n    \
         assert.isTrue(stylesheet().contains(\".minw-285{min-width:285px}\"));\n}\n",
    );
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    assert_eq!(
        style_graphs_drawn(&run.all()),
        Some(1),
        "{}",
        indent(&run.all())
    );
}

/// **A test build that hands a node its styles through a generic struct draws
/// the style graph once.** A generic parameter a node reads through a field
/// stands for every caller's argument, and finding one drew the graph of what
/// reads what again, over every declaration, once per round that found more.
/// Only the declarations that call such a function read differently.
#[test]
fn a_style_handed_through_a_generic_struct_draws_the_style_graph_once() {
    let scratch = Scratch::repo("profile-styled-generic");
    scratch.write(
        "lib/card/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/card.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/card/lib.buri",
        "from \"ui/node\" import * as ui;\n\
         from \"ui/node\" import { Node };\n\
         from \"ui/style\" import { Style };\n\n\
         export struct Props<C> {\n    export children: [Node<C>],\n    \
         export styles: [Style],\n}\n\n\
         export fn card<C>(props: Props<C>): Node<C> {\n    \
         ui.stack({ styles: [.Group(props.styles)], children: props.children })\n}\n\n\
         export fn framed<C>(props: Props<C>): Node<C> {\n    \
         card(Props { children: [card(props)], styles: [.MinWidth(.Px(9))] })\n}\n",
    );
    scratch.write(
        "lib/card/test/card.buri",
        "from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect\" import { Ui };\n\
         from \"platform/effect/testing\" import { headless, render, stylesheet };\n\
         from \"//lib/card\" import { framed, Props };\n\n\
         test \"a framed card's styles are its classes\" {\n    \
         let ctx = context {\n        Ui: headless(),\n    };\n    \
         let page = render(ctx, framed(Props { children: [], styles: [.MinWidth(.Px(286))] }));\n    \
         assert.equal(page.markup(), \"e 0 class:minw-9\\ne 1 class:minw-286\");\n    \
         assert.isTrue(stylesheet().contains(\".minw-286{min-width:286px}\"));\n}\n",
    );
    let run = scratch.run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
    assert_eq!(
        style_graphs_drawn(&run.all()),
        Some(1),
        "{}",
        indent(&run.all())
    );
}

/// The times a `BURI_PROFILE=1` run searched a type for a value (`type
/// values searched` in the report).
fn type_values_searched(all: &str) -> Option<u64> {
    let line = all
        .lines()
        .find(|l| l.starts_with("type values searched "))?;
    line.trim_start_matches("type values searched ")
        .trim()
        .parse()
        .ok()
}

/// **Finding that each of a chain of structs has a value searches each
/// once.** Each struct holding the last inline was searched for a value from
/// scratch, through every struct below it: a chain of five thousand took
/// 129 B instructions to check, against 0.2 B now.
#[test]
fn a_chain_of_structs_each_holding_the_last_is_searched_for_values_once() {
    let searched = |n: usize| {
        let scratch = Scratch::repo("profile-struct-chain");
        scratch.write("lib/chain/BUILD.buri", "library {}\n");
        let mut source = String::from("export struct S0 {\n    export v: Int,\n}\n");
        for i in 1..n {
            let j = i - 1;
            source.push_str(&format!(
                "\nexport struct S{i} {{\n    export inner: S{j},\n}}\n"
            ));
        }
        scratch.write("lib/chain/lib.buri", &source);
        let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        type_values_searched(&run.all()).map(|n| n as f64)
    };
    grows_linearly("a chain of structs, searching for values", searched, 300);
}

/// A suite that writes, appends to, reads, renames, lists and removes `n`
/// files in one directory of the testing filesystem.
fn many_files_suite(n: usize) -> Scratch {
    let scratch = Scratch::repo("profile-many-files");
    scratch.write(
        "lib/files/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/files.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/files/lib.buri", "export fn unused(): Int { 0 }\n");
    scratch.write(
        "lib/files/test/files.buri",
        &format!(
            "from \"core/fs\" import * as fs;\n\
             from \"core/fs\" import {{ FileSystemRead, FileSystemWrite }};\n\
             from \"core/path\" import * as path;\n\
             from \"core/str\" import * as str;\n\
             from \"core/testing/assert\" import * as assert;\n\
             from \"platform/effect\" import {{ Allocator }};\n\
             from \"platform/effect/testing\" import {{ alloc, fs as disk }};\n\n\
             fn fill<C: Allocator + FileSystemRead + FileSystemWrite>(ctx: C, i: Int, n: Int): Int {{\n    \
             if (i == n) {{\n        0\n    }} else {{\n        \
             let at = path.of(ctx, str.format(ctx, \"d/f${{i}}\"));\n        \
             assert.ok(fs.writeText(ctx, at, \"x\"));\n        \
             assert.ok(fs.append(ctx, at, [33]));\n        \
             assert.equal(assert.ok(fs.readText(ctx, at)), \"x!\");\n        \
             assert.ok(fs.rename(ctx, at, path.of(ctx, str.format(ctx, \"d/g${{i}}\"))));\n        \
             fill(ctx, i + 1, n) + 1\n    }}\n}}\n\n\
             fn empty<C: Allocator + FileSystemWrite>(ctx: C, i: Int, n: Int): Int {{\n    \
             if (i == n) {{\n        0\n    }} else {{\n        \
             assert.ok(fs.remove(ctx, path.of(ctx, str.format(ctx, \"d/g${{i}}\"))));\n        \
             empty(ctx, i + 1, n) + 1\n    }}\n}}\n\n\
             test \"{n} files come and go\" {{\n    \
             let files = disk();\n    \
             let ctx = context {{\n        Allocator: alloc(),\n        \
             FileSystemRead: files,\n        FileSystemWrite: files,\n    }};\n    \
             assert.ok(fs.makeDir(ctx, path.of(ctx, \"d\")));\n    \
             assert.equal(fill(ctx, 0, {n}), {n});\n    \
             assert.equal(assert.ok(fs.listDir(ctx, path.of(ctx, \"d\"))).length(), {n});\n    \
             assert.equal(empty(ctx, 0, {n}), {n});\n    \
             assert.isEmpty(assert.ok(fs.listDir(ctx, path.of(ctx, \"d\"))));\n}}\n"
        ),
    );
    scratch
}

/// **The testing filesystem is linear in the files it holds.** Every read,
/// write and parent check scanned a list of every file, and a listing
/// deduplicated against a list of every name, so a suite's filesystem work
/// grew with the square of its files.
#[test]
fn the_test_filesystem_is_linear_in_its_files() {
    grows_linearly(
        "a suite over many files",
        |n| {
            let run =
                many_files_suite(n).run_with_env(&["test", "//..."], &[("BURI_PROFILE", "1")]);
            run.ok();
            assert_eq!(run.tests_passed(), 1, "{}", indent(&run.all()));
            work_count(&run.all(), "testing filesystem keys walked")
        },
        2000,
    );
}

/// The `source:` line's count of lines of code.
fn source_lines(report: &str) -> u64 {
    let line = report
        .lines()
        .find_map(|l| l.strip_prefix("source: "))
        .unwrap_or_else(|| panic!("no `source:` line in\n{}", indent(report)));
    line.split_whitespace().next().unwrap().parse().unwrap()
}

/// A cold profiled `buri build` of `target`, and its count of lines of code.
fn lines_built(scratch: &Scratch, target: &str) -> u64 {
    scratch.run(&["clean"]).ok();
    let run = scratch.run_with_env(&["build", target], &[("BURI_PROFILE", "1")]);
    run.ok();
    source_lines(&run.all())
}

/// A native program at `dir` printing `word`: eight lines of code.
fn printing(scratch: &Scratch, dir: &str, word: &str) {
    scratch.write(
        &format!("{dir}/BUILD.buri"),
        &format!(
            "binary {{\n    outputs: [\n        {{ platform: \"native\", variant: \"{}\" }},\n    ]\n}}\n",
            host_variant()
        ),
    );
    scratch.write(
        &format!("{dir}/main.buri"),
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
             from \"native\" import {{ NativeHost }};\n\
             from \"core/io\" import * as io;\n\
             export fn main(host: NativeHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
             let _ = io.println(ctx, \"{word}\").ignore();\n    \
             .Ok(())\n}}\n"
        ),
    );
}

/// **The report's lines of code leave out blank lines and comments.** The
/// compile goals are rates per line of code, so a commented file is no
/// faster to compile than the same code bare.
#[test]
fn the_line_count_leaves_out_blank_lines_and_comments() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = Scratch::repo("profile-lines");
    printing(&scratch, "app", "hi");
    let bare = lines_built(&scratch, "//app");
    scratch.edit(
        "app/main.buri",
        "export fn main",
        "\n\n// A plain comment.\n\n/// The program.\n/// It prints.\nexport fn main",
    );
    scratch.edit(
        "app/main.buri",
        "    .Ok(())",
        "\n    // Done.\n    .Ok(())",
    );
    assert_eq!(
        lines_built(&scratch, "//app"),
        bare,
        "blank or comment lines were counted as code"
    );
    scratch.edit(
        "app/main.buri",
        "    .Ok(())",
        "    let _ = io.println(ctx, \"again\").ignore();\n    .Ok(())",
    );
    assert_eq!(lines_built(&scratch, "//app"), bare + 1);
}

/// **Two programs that share the standard library count it once.** Building
/// both together counts the first's lines and the second's own source, and
/// not the library again.
#[test]
fn the_line_count_counts_the_standard_library_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = Scratch::repo("profile-lines-once");
    printing(&scratch, "p0", "zero");
    printing(&scratch, "p1", "one");
    let first = lines_built(&scratch, "//p0");
    let both = lines_built(&scratch, "//...");
    assert!(
        first > 1000,
        "the standard library went uncounted: {first} lines"
    );
    // `p1`'s build file is `p0`'s, word for word, so only its main is new.
    assert_eq!(both, first + 8, "the standard library was counted twice");
}

/// **A profiled run counts lines of code as it lexes them.** The count read
/// each file again, a search per file for its tokens' lines, which was 7 to
/// 9% of the `other` row on the goals' builds. A comment over several lines
/// between tokens leaves the lines it ends on counted once each.
#[test]
fn the_line_count_reads_no_file_again() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = Scratch::repo("profile-lines-lexed");
    printing(&scratch, "app", "hi");
    let bare = lines_built(&scratch, "//app");
    let report = scratch
        .run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")])
        .all();
    assert!(
        !report.contains("bytes searched for line ends"),
        "the line count searched the source again:\n{}",
        indent(&report)
    );
    scratch.edit(
        "app/main.buri",
        "    .Ok(())",
        "    /* Done,\n       at last. */ .Ok(())",
    );
    assert_eq!(lines_built(&scratch, "//app"), bare);
    scratch.edit(
        "app/main.buri",
        "    /* Done,",
        "    let _ = io.println(ctx, /* a\n word */ \"again\").ignore();\n    /* Done,",
    );
    assert_eq!(lines_built(&scratch, "//app"), bare + 2);
}

/// **A build told to count one phase for callgrind builds as usual outside
/// valgrind**, whatever the group: `BURI_PROFILE_COLLECT`'s requests do
/// nothing there, and a group it doesn't know is ignored.
#[test]
fn a_build_counting_one_phase_for_callgrind_builds_as_usual() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = Scratch::repo("profile-collect");
    printing(&scratch, "app", "hi");
    for group in ["parse", "check", "other", "nonsense"] {
        scratch.run(&["clean"]).ok();
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_PROFILE_COLLECT", group)],
        );
        run.ok().says("\n  lex+parse ").says("\n  check ");
    }
}

/// **A build callgrind measures counts none of the profile's own work**, so
/// the goals count what a build does without the profile: under any
/// `BURI_PROFILE_COLLECT` group, the report prints no work counts, and
/// without one it does.
#[test]
fn a_build_callgrind_measures_counts_no_work_of_the_profile() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = Scratch::repo("profile-collect-work");
    printing(&scratch, "app", "hi");
    scratch.run(&["clean"]).ok();
    scratch
        .run_with_env(&["build", "//app"], &[("BURI_PROFILE", "1")])
        .ok()
        .says("\nbodies checked ")
        .says("\nlocals compared in a lookup ");
    for group in ["check", "whole"] {
        scratch.run(&["clean"]).ok();
        scratch
            .run_with_env(
                &["build", "//app"],
                &[("BURI_PROFILE", "1"), ("BURI_PROFILE_COLLECT", group)],
            )
            .ok()
            .says("\n  check ")
            .silent_about("bodies checked")
            .silent_about("locals compared in a lookup");
    }
}

/// `buri build //...` of a repository holding a page, a node program of `n`
/// small functions that imports nothing from `ui/`, or both. Answers the
/// functions monomorphization walked for styles.
fn page_and_program(page: bool, program: Option<usize>) -> Option<f64> {
    let scratch = Scratch::repo("profile-page-and-program");
    if page {
        scratch.write(
            "cmd/page/BUILD.buri",
            "binary {\n    outputs: [{ platform: \"web\" }]\n}\n",
        );
        scratch.write(
            "cmd/page/main.buri",
            "from \"core/io\" import * as io;\n\
             from \"platform/effect\" import { Allocator, Stdout, Ui, Watch };\n\
             from \"ui/node\" import * as ui;\n\
             from \"web\" import { WebHost };\n\n\
             export fn main(host: WebHost): Result<(), Str> {\n    \
             let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Ui: host.ui, Watch: host.watch };\n    \
             let _ = io.println(ctx, \"page\").mapErr(fn(_e) => \"could not write\")?;\n    \
             let app = ui.text({ content: .Const(\"app\") });\n    \
             ui.mount(ctx, ui.stack({ styles: [.MinWidth(.Px(285))], children: [app] }), [])\n}\n",
        );
    }
    if let Some(n) = program {
        let steps: String = (0..n)
            .map(|i| {
                format!(
                    "fn step{i}(x: Int): Int {{\n    let a = (x * {i} + x * 3 - x / 7 + (x % 11) * (x + 5) - (x * x) % 13) % 1013;\n    \
                     let b = if (a > 500) {{ a - 7 }} else {{ a + 11 }};\n    \
                     [a, b, x].length() + b\n}}\n\n"
                )
            })
            .collect();
        let calls: String = (0..n)
            .map(|i| format!("    let t{} = (t{i} + step{i}(t{i})) % 100003;\n", i + 1))
            .collect();
        scratch.write(
            "cmd/tool/BUILD.buri",
            "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
        );
        scratch.write(
            "cmd/tool/main.buri",
            &format!(
                "from \"core/io\" import * as io;\n\
                 from \"platform/effect\" import {{ Allocator, Stdout }};\n\
                 from \"node\" import {{ NodeHost }};\n\n{steps}\
                 fn many(x: Int): Int {{\n    let t0 = x;\n{calls}    t{n}\n}}\n\n\
                 export fn main(host: NodeHost): Result<(), Str> {{\n    \
                 let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
                 io.println(ctx, \"${{many(2)}}\").mapErr(fn(_e) => \"could not write\")\n}}\n"
            ),
        );
    }
    let run = scratch.run_with_env(&["build", "//...", "--force"], &[("BURI_PROFILE", "1")]);
    run.ok();
    work_count(&run.all(), "functions surveyed for styles")
}

/// **A program with no styles pays nothing for a page built beside it.** One
/// compilation checks both and holds `ui/style` for the page, and every
/// function of the program was walked for styles none of its values can hold:
/// monomorphizing the two together took 1.12 times what the two took apart, at
/// 400 functions. A count of the functions walked for styles, which no load
/// can move.
#[test]
fn a_program_with_no_styles_pays_nothing_for_a_page_beside_it() {
    let n = 400;
    let (Some(both), Some(page), Some(program)) = (
        page_and_program(true, Some(n)),
        page_and_program(true, None),
        page_and_program(false, Some(n)),
    ) else {
        return;
    };
    assert!(
        both <= page + program,
        "{both} functions walked for styles building a page and a program together, \
         against {page} and {program} apart"
    );
}

/// A page of `n` views, each handing its own styles to a generic helper in a
/// pair, whose style list the helper gives a node. The helper's parameter
/// goes further than its result, so each view reads differently once that's
/// found. Answers the page's stylesheet and the build's `BURI_PROFILE` report.
fn views_through_a_generic_helper(n: usize) -> (String, String) {
    let scratch = Scratch::repo("profile-views-through-a-helper");
    scratch.write(
        "cmd/page/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"web\" }]\n}\n",
    );
    let views: String = (0..n)
        .map(|i| {
            format!(
                "fn view{i}<C>(): Node<C> {{\n    \
                 let styles: [Style] = [.MinWidth(.Px({}))];\n    \
                 ui.stack({{ styles: [], children: [styled(({i}, styles), [])] }})\n}}\n\n",
                300 + i
            )
        })
        .collect();
    let shown: Vec<String> = (0..n).map(|i| format!("view{i}()")).collect();
    scratch.write(
        "cmd/page/main.buri",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout, Ui, Watch }};\n\
             from \"ui/node\" import * as ui;\n\
             from \"ui/node\" import {{ Node }};\n\
             from \"ui/style\" import {{ Style }};\n\
             from \"web\" import {{ WebHost }};\n\n\
             fn styled<T, C>(pair: (T, [Style]), children: [Node<C>]): Node<C> {{\n    \
             ui.stack({{ styles: pair.1, children: children }})\n}}\n\n{views}\
             export fn main(host: WebHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Ui: host.ui, Watch: host.watch }};\n    \
             ui.mount(ctx, ui.stack({{ styles: [], children: [{}] }}), [])\n}}\n",
            shown.join(", ")
        ),
    );
    let run = scratch.run_with_env(
        &["build", "//cmd/page"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    (scratch.read(".buri/out/web/cmd/page/main.css"), run.all())
}

/// **A generic helper styles each node it builds with its caller's styles.**
/// The stylesheet holds every view's width.
#[test]
fn a_generic_helper_styles_each_node_with_its_callers_styles() {
    let (sheet, _) = views_through_a_generic_helper(3);
    for px in 300..303 {
        assert!(
            sheet.contains(&format!(".minw-{px}{{min-width:{px}px}}")),
            "{sheet}"
        );
    }
}

/// **A view is drawn again once when its helper's parameter escapes.** The
/// style graph drew each such view twice more: once to take out what it read
/// before, and once for what it reads now. Now the graph keeps the part each
/// was drawn with. A count of the parts drawn, which no load can move.
#[test]
fn a_view_is_drawn_again_once_when_its_helper_escapes() {
    let n = 20;
    let drawn = |n| work_count(&views_through_a_generic_helper(n).1, "style parts drawn");
    let (Some(small), Some(large)) = (drawn(n), drawn(2 * n)) else {
        return;
    };
    assert!(
        large - small <= 2.0 * n as f64,
        "{small} parts drawn for {n} views, {large} for {}",
        2 * n
    );
}

/// A page of `n` views, each handing its own styles to the first of `m`
/// generic helpers in a pair. Each helper hands the pair on to the next, and
/// the last gives its style list a node, so the escape loop finds one more
/// helper's parameter going further than its result each round. Answers the
/// page's stylesheet and the build's `BURI_PROFILE` report.
fn views_through_a_chain_of_helpers(n: usize, m: usize) -> (String, String) {
    let scratch = Scratch::repo("profile-views-through-a-chain-of-helpers");
    scratch.write(
        "cmd/page/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"web\" }]\n}\n",
    );
    let helpers: String = (1..m)
        .map(|i| {
            format!(
                "fn styled{i}<T, C>(pair: (T, [Style]), children: [Node<C>]): Node<C> {{\n    \
                 styled{}(pair, children)\n}}\n\n",
                i - 1
            )
        })
        .collect();
    let views: String = (0..n)
        .map(|i| {
            format!(
                "fn view{i}<C>(): Node<C> {{\n    \
                 let styles: [Style] = [.MinWidth(.Px({}))];\n    \
                 ui.stack({{ styles: [], children: [styled{}(({i}, styles), [])] }})\n}}\n\n",
                300 + i,
                m - 1
            )
        })
        .collect();
    let shown: Vec<String> = (0..n).map(|i| format!("view{i}()")).collect();
    scratch.write(
        "cmd/page/main.buri",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout, Ui, Watch }};\n\
             from \"ui/node\" import * as ui;\n\
             from \"ui/node\" import {{ Node }};\n\
             from \"ui/style\" import {{ Style }};\n\
             from \"web\" import {{ WebHost }};\n\n\
             fn styled0<T, C>(pair: (T, [Style]), children: [Node<C>]): Node<C> {{\n    \
             ui.stack({{ styles: pair.1, children: children }})\n}}\n\n{helpers}{views}\
             export fn main(host: WebHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Ui: host.ui, Watch: host.watch }};\n    \
             ui.mount(ctx, ui.stack({{ styles: [], children: [{}] }}), [])\n}}\n",
            shown.join(", ")
        ),
    );
    let run = scratch.run_with_env(
        &["build", "//cmd/page"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    (scratch.read(".buri/out/web/cmd/page/main.css"), run.all())
}

/// **Views styled through a chain of generic helpers keep their styles.**
/// The stylesheet holds every view's width.
#[test]
fn views_styled_through_a_chain_of_helpers_keep_their_styles() {
    let (sheet, _) = views_through_a_chain_of_helpers(3, 4);
    for px in 300..303 {
        assert!(
            sheet.contains(&format!(".minw-{px}{{min-width:{px}px}}")),
            "{sheet}"
        );
    }
}

/// **The escape loop follows each read once, however many rounds it takes.**
/// Each round walked everything a node reads again, so a chain of `m`
/// helpers, one more found escaping a round, walked `n` views' reads about
/// `m` times, about 3,500 reads a round here. A count of the reads
/// followed, which no load can move.
#[test]
fn the_escape_loop_follows_each_read_once() {
    let (n, m) = (40, 6);
    let reached = |m| {
        work_count(
            &views_through_a_chain_of_helpers(n, m).1,
            "style reads reached",
        )
    };
    let (Some(small), Some(large)) = (reached(m), reached(2 * m)) else {
        return;
    };
    assert!(
        large - small < (n * m) as f64,
        "{small} reads reached through a chain of {m} helpers, {large} through {}",
        2 * m
    );
}

/// **The escape loop walks a function's locals again only once redrawn.**
/// Each round walked every escaping root's locals again, so a chain of `m`
/// helpers, one more found escaping a round, walked 147 locals more for `m`
/// more helpers here, where now it walks 6. A count of the locals walked,
/// which no load can move.
#[test]
fn the_escape_loop_walks_only_what_a_round_redrew() {
    let (n, m) = (40, 6);
    let walked = |m| {
        work_count(
            &views_through_a_chain_of_helpers(n, m).1,
            "style locals walked for escapes",
        )
    };
    let (Some(small), Some(large)) = (walked(m), walked(2 * m)) else {
        return;
    };
    assert!(
        large - small < n as f64,
        "{small} locals walked through a chain of {m} helpers, {large} through {}",
        2 * m
    );
}

/// **A redraw sorts again only the reads beside the ones it took out.**
/// Each round of the escape loop sorted every read in the graph again, so a
/// chain of `m` helpers, one more found escaping a round, sorted `n` views'
/// reads about `m` times. A count of the reads sorted, which no load can
/// move.
#[test]
fn a_redraw_sorts_only_the_reads_it_touches() {
    let (n, m) = (40, 6);
    let sorted = |m| {
        work_count(
            &views_through_a_chain_of_helpers(n, m).1,
            "style reads sorted",
        )
    };
    let (Some(small), Some(large)) = (sorted(m), sorted(2 * m)) else {
        return;
    };
    assert!(
        large - small < (n * m) as f64,
        "{small} reads sorted through a chain of {m} helpers, {large} through {}",
        2 * m
    );
}

/// A page of `k` views, each giving its own node the styles of `chain`, which
/// picks one of `n` lists, each through the list before it. Answers the
/// page's stylesheet and the build's `BURI_PROFILE` report.
fn views_of_a_long_chain(k: usize, n: usize) -> (String, String) {
    let scratch = Scratch::repo("profile-views-of-a-long-chain");
    scratch.write(
        "cmd/page/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"web\" }]\n}\n",
    );
    let picks: String = (1..=n)
        .map(|i| {
            format!(
                "    let s{i}: [Style] = if (flag) {{ s{} }} else {{ [.MinWidth(.Px({}))] }};\n",
                i - 1,
                300 + i
            )
        })
        .collect();
    let views: String = (0..k)
        .map(|j| {
            format!(
                "fn view{j}<C>(flag: Bool): Node<C> {{\n    \
                 ui.stack({{ styles: chain(flag), children: [] }})\n}}\n\n"
            )
        })
        .collect();
    let shown: Vec<String> = (0..k).map(|j| format!("view{j}(true)")).collect();
    scratch.write(
        "cmd/page/main.buri",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout, Ui, Watch }};\n\
             from \"ui/node\" import * as ui;\n\
             from \"ui/node\" import {{ Node }};\n\
             from \"ui/style\" import {{ Style }};\n\
             from \"web\" import {{ WebHost }};\n\n\
             fn chain(flag: Bool): [Style] {{\n    \
             let s0: [Style] = [.MinWidth(.Px(300))];\n{picks}    s{n}\n}}\n\n{views}\
             export fn main(host: WebHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Ui: host.ui, Watch: host.watch }};\n    \
             ui.mount(ctx, ui.stack({{ styles: [], children: [{}] }}), [])\n}}\n",
            shown.join(", ")
        ),
    );
    let run = scratch.run_with_env(
        &["build", "//cmd/page"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    (scratch.read(".buri/out/web/cmd/page/main.css"), run.all())
}

/// **A node styled by a long chain of picks holds every list it can pick.**
/// The stylesheet holds each list's width, for each view.
#[test]
fn a_node_styled_through_a_chain_of_picks_holds_every_list() {
    let (sheet, _) = views_of_a_long_chain(3, 5);
    for px in 300..=305 {
        assert!(
            sheet.contains(&format!(".minw-{px}{{min-width:{px}px}}")),
            "{sheet}"
        );
    }
}

/// A page whose one node is styled by a pick of two lists, beside `m`
/// generic functions no node calls, each handing what it's given through `r`
/// locals. Answers the page's stylesheet and the build's `BURI_PROFILE`
/// report.
fn a_node_beside_unused_helpers(m: usize, r: usize) -> (String, String) {
    let scratch = Scratch::repo("profile-a-node-beside-unused-helpers");
    scratch.write(
        "cmd/page/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"web\" }]\n}\n",
    );
    let unused: String = (0..m)
        .map(|j| {
            let hands: String = (1..=r)
                .map(|i| format!("    let x{i}: T = x{};\n", i - 1))
                .collect();
            format!("fn unused{j}<T>(x0: T): T {{\n{hands}    x{r}\n}}\n\n")
        })
        .collect();
    scratch.write(
        "cmd/page/main.buri",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout, Ui, Watch }};\n\
             from \"ui/node\" import * as ui;\n\
             from \"ui/node\" import {{ Node }};\n\
             from \"ui/style\" import {{ Style }};\n\
             from \"web\" import {{ WebHost }};\n\n\
             fn view<C>(flag: Bool): Node<C> {{\n    \
             let wide: [Style] = [.MinWidth(.Px(300))];\n    \
             let styles: [Style] = if (flag) {{ wide }} else {{ [.MinWidth(.Px(301))] }};\n    \
             ui.stack({{ styles: styles, children: [] }})\n}}\n\n{unused}\
             export fn main(host: WebHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Ui: host.ui, Watch: host.watch }};\n    \
             ui.mount(ctx, ui.stack({{ styles: [], children: [view(true)] }}), [])\n}}\n"
        ),
    );
    let run = scratch.run_with_env(
        &["build", "//cmd/page"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    (scratch.read(".buri/out/web/cmd/page/main.css"), run.all())
}

/// **A node beside generic functions no node calls keeps both its widths.**
#[test]
fn a_node_beside_unused_helpers_keeps_its_styles() {
    let (sheet, _) = a_node_beside_unused_helpers(3, 4);
    for px in [300, 301] {
        assert!(
            sheet.contains(&format!(".minw-{px}{{min-width:{px}px}}")),
            "{sheet}"
        );
    }
}

/// **The style pass looks up only the reads a walk follows.** Each read's
/// demand was looked up as it went in the graph, so `m` more functions no
/// node calls, each with `r` reads, cost about `m * r` lookups. A count of
/// the reads looked up, which no load can move.
#[test]
fn reads_no_node_reaches_are_never_looked_up() {
    let (m, r) = (10, 20);
    let numbered = |m| {
        work_count(
            &a_node_beside_unused_helpers(m, r).1,
            "style reads numbered",
        )
    };
    let (Some(small), Some(large)) = (numbered(m), numbered(2 * m)) else {
        return;
    };
    assert!(
        large - small < (m * r / 2) as f64,
        "{small} reads numbered beside {m} unused helpers of {r} reads, {large} beside {}",
        2 * m
    );
}

/// **What a style list reads is summed up once, however many nodes read
/// it.** Each node walked everything its list reads, so `k` nodes reading a
/// chain of `n` lists walked it `k` times. A count of the demands walked,
/// which no load can move.
#[test]
fn a_chain_many_nodes_read_is_summed_up_once() {
    let (k, n) = (10, 40);
    let summed = |k| {
        work_count(
            &views_of_a_long_chain(k, n).1,
            "style demands summed for leaves",
        )
    };
    let (Some(small), Some(large)) = (summed(k), summed(2 * k)) else {
        return;
    };
    assert!(
        large - small < (k * n) as f64,
        "{small} demands summed for {k} views of a chain of {n}, {large} for {}",
        2 * k
    );
}

/// `n` helpers, each called once by `total` and so inlined there, which leaves
/// every one of them reached by nothing. `main` calls `total` twice, so
/// `total` is not inlined, and `main`'s size does not depend on `n`.
fn inlined_helpers(n: usize) -> (String, String) {
    let mut items: String = (0..n)
        .map(|i| format!("fn helper{i}(x: Int): Int {{\n    x * 3 + {i}\n}}\n\n"))
        .collect();
    let sum: Vec<String> = (0..n).map(|i| format!("helper{i}(x + {i})")).collect();
    items.push_str(&format!(
        "fn total(x: Int): Int {{\n    {}\n}}\n",
        sum.join(" + ")
    ));
    let body = "    let _ = io.println(ctx, \"${total(1) - total(2)}\").ignore();\n".to_string();
    (items, body)
}

/// `work` in `buri build` of [`inlined_helpers`], at `n` and at twice `n`.
fn with_helpers(platform: &str, work: &str, n: usize) -> (f64, f64) {
    let count = |n| {
        let (items, body) = inlined_helpers(n);
        counted_work(platform, &items, &body, work).unwrap()
    };
    (count(n), count(2 * n))
}

/// **A native build compiles nothing for a function nothing reaches.**
/// Inlining a helper at its one call site leaves the helper reached by
/// nothing, and each one was still compiled to an abort and linked. A count
/// of the functions compiled, which no load can move.
#[test]
fn a_native_build_compiles_nothing_for_an_inlined_helper() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (few, many) = with_helpers("native", "functions compiled", 20);
    assert_eq!(
        few, many,
        "{few} functions compiled with 20 inlined helpers, {many} with 40"
    );
}

/// **A JavaScript build declares nothing for a function nothing reaches.**
/// The minifier dropped such a function, but only after every one had been
/// generated and folded. A count of the functions declared, which no load can
/// move.
#[test]
fn a_javascript_build_declares_nothing_for_an_inlined_helper() {
    let (few, many) = with_helpers("node", "javascript functions declared", 20);
    assert_eq!(
        few, many,
        "{few} functions declared with 20 inlined helpers, {many} with 40"
    );
}

/// `n` helpers with one body, each called twice by `total` so that none is
/// inlined. Every one is its own function to the middle end, and the same
/// JavaScript: wrapping arithmetic can't abort, so no operation names where
/// it was written.
fn twin_helpers(n: usize) -> (String, String) {
    let mut items: String = (0..n)
        .map(|i| {
            format!(
                "fn helper{i}(x: Int): Int {{\n    \
                 let a = x.wrappingMultiply(3).wrappingAdd(1);\n    \
                 let b = a.wrappingMultiply(a) % 1009;\n    \
                 let c = b.wrappingAdd(a.wrappingMultiply(7));\n    \
                 let d = (c % 101).wrappingAdd(b);\n    \
                 d.wrappingMultiply(2).wrappingAdd(c)\n}}\n\n"
            )
        })
        .collect();
    let sum: Vec<String> = (0..n)
        .map(|i| format!("helper{i}(x) + helper{i}(x + 1)"))
        .collect();
    items.push_str(&format!(
        "fn total(x: Int): Int {{\n    {}\n}}\n",
        sum.join(" + ")
    ));
    let body =
        "    let _ = io.println(ctx, \"total ${total(1) + total(2)}\").ignore();\n".to_string();
    (items, body)
}

/// What [`twin_helpers`]'s program prints, worked out here.
fn twin_total(n: i64) -> i64 {
    let helper = |x: i64| {
        let a = x * 3 + 1;
        let b = a * a % 1009;
        let c = b + a * 7;
        let d = c % 101 + b;
        d * 2 + c
    };
    let total = |x| n * (helper(x) + helper(x + 1));
    total(1) + total(2)
}

/// **A JavaScript build folds one body once.** Functions that print the same
/// are merged into one, and the minifier did that only after folding every
/// one of them. A count of the functions folded, which no load can move, and
/// the program still prints what its source says.
#[test]
fn a_javascript_build_folds_one_body_once() {
    let folded = |n| {
        let (items, body) = twin_helpers(n);
        counted_work("node", &items, &body, "javascript functions folded").unwrap()
    };
    let (few, many) = (folded(20), folded(40));
    assert_eq!(
        few, many,
        "{few} functions folded with 20 helpers of one body, {many} with 40"
    );
    let (items, body) = twin_helpers(40);
    large_shape("node", &items, &body)
        .run(&["run", "//app"])
        .ok()
        .says(&format!("total {}", twin_total(40)));
}

/// A record of `n` `Int` fields that `steps` recursive functions each take
/// unchanged three calls deep and read one field of, and the sum `main`
/// prints of them.
fn wide_record_passed(n: usize, steps: usize) -> (String, String, usize) {
    let fields: Vec<String> = (0..n).map(|i| format!("    a{i}: Int,")).collect();
    let made: Vec<String> = (0..n).map(|i| format!("a{i}: {i}")).collect();
    let field = |s: usize| s * (n - 1) / steps.max(2);
    let bumps: String = (0..steps)
        .map(|s| {
            let f = field(s);
            format!(
                "fn bump{s}(r: R, k: Int): Int {{\n    \
                 if (k <= 0) {{ r.a{f} }} else {{ bump{s}(r, k - 1) + 1 }}\n}}\n"
            )
        })
        .collect();
    let items = format!(
        "struct R {{\n{fields}\n}}\n\n{bumps}",
        fields = fields.join("\n")
    );
    let sum: Vec<String> = (0..steps).map(|s| format!("bump{s}(r, 3)")).collect();
    let body = format!(
        "    let r = R {{ {made} }};\n    let t = {sum};\n    \
         let _ = io.println(ctx, \"${{t}}\").ignore();\n",
        made = made.join(", "),
        sum = sum.join(" + "),
    );
    (items, body, (0..steps).map(|s| field(s) + 3).sum())
}

/// **A wide record passed between functions runs right, and a copy of it is a
/// few holes however wide it is.** Each copy was a stencil per thirty-two
/// bytes, so a record of a few hundred words passed to a call was hundreds of
/// stencils laid out and patched one by one.
#[test]
fn a_wide_record_passed_between_functions_runs_and_copies_in_a_few_holes() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let holes = |n: usize| {
        let (items, body, printed) = wide_record_passed(n, 12);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        work_count(&run.all(), "holes patched").unwrap()
    };
    // 134 fields is 1072 bytes, wide enough for the loop, and leaves a tail
    // after the looped runs. The record's literal alone costs about six holes
    // a field; copies by the run of thirty-two bytes cost four times that.
    let (narrow, wide) = (holes(134), holes(402));
    let per_field = (wide - narrow) / 268.0;
    assert!(
        per_field <= 12.0,
        "a record 268 fields wider patched {per_field:.1} more holes per field \
         ({narrow} at 134 fields, {wide} at 402)"
    );
}

/// **A record too narrow for the copy loop is copied a hundred and
/// twenty-eight bytes to a stencil.** Copies under the loop went thirty-two
/// bytes to a stencil, so a record of thirty-one words was eight stencils on
/// every call it was passed to; it is three now.
#[test]
fn a_mid_sized_record_passed_between_functions_copies_in_few_holes() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let holes = |n: usize| {
        let (items, body, printed) = wide_record_passed(n, 12);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        work_count(&run.all(), "holes patched").unwrap()
    };
    // Eight fields is 64 bytes and thirty-one is 248, just under the loop's
    // 256. Thirty-two-byte copies cost about 24 holes a field between them,
    // 128-byte copies about 12.
    let (narrow, wide) = (holes(8), holes(31));
    let per_field = (wide - narrow) / 23.0;
    assert!(
        per_field <= 16.0,
        "a record 23 fields wider patched {per_field:.1} more holes per field \
         ({narrow} at 8 fields, {wide} at 31)"
    );
}

/// `n` functions returning a record each arm of an `if` builds, and `n`
/// returning a number each arm computes, with a `main` that prints the sum of
/// their answers. Answers the items, the body and what it prints.
fn returned_from_arms(n: usize) -> (String, String, usize) {
    let items: String = (0..n)
        .map(|i| {
            format!(
                "fn make{i}(a: Int): P {{\n    \
                 if (a > {i}) {{ P {{ x: a, y: a + {i}, z: a * 2 }} }} \
                 else {{ P {{ x: {i}, y: a, z: 0 }} }}\n}}\n\n\
                 fn pick{i}(a: Int): Int {{\n    \
                 if (a > {i}) {{ a * 3 }} else {{ a + {i} }}\n}}\n\n"
            )
        })
        .collect();
    let sum: Vec<String> = (0..n)
        .map(|i| format!("make{i}({}).y + pick{i}({i})", i * 2))
        .collect();
    let body = format!(
        "    let t = {};\n    let _ = io.println(ctx, \"${{t}}\").ignore();\n",
        sum.join(" + ")
    );
    let items = format!("struct P {{\n    x: Int,\n    y: Int,\n    z: Int,\n}}\n\n{items}");
    (items, body, 5 * n * (n - 1) / 2)
}

/// **A value each arm of an `if` computes is returned where it is built.**
/// Both arms jumped to a block that copied its parameter into the return
/// area, and a record built in the returning block was copied there too, so
/// every such function paid a copy on every return. Now each arm returns, and
/// the record's fields are written into the return area.
#[test]
fn values_returned_from_arms_are_built_in_the_return_area() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let copies = |n: usize| {
        let (items, body, printed) = returned_from_arms(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        work_count(&run.all(), "holes copying returns").unwrap()
    };
    // Each function copied its answer into the return area: a record of three
    // words in two stencils, and a word in one, each of three holes.
    let (few, many) = (copies(8), copies(24));
    let per_pair = (many - few) / 16.0;
    assert!(
        per_pair < 1.0,
        "16 more pairs of functions patched {per_pair:.1} more holes each copying \
         returns ({few} at 8, {many} at 24)"
    );
}

/// `n` functions each called with two string literals around a call made for
/// the same call's arguments, with a `main` that prints the sum of their
/// answers. Answers the items, the body and what it prints.
fn literals_around_calls(n: usize) -> (String, String, usize) {
    let mut items = String::from(
        "fn down(n: Int): Int {\n    if (n <= 0) { 0 } else { 1 + down(n - 1) }\n}\n\n",
    );
    for i in 0..n {
        items.push_str(&format!(
            "fn tag{i}(a: Str, k: Int, b: Str): Int {{\n    \
             if (a == b) {{ down(k) }} else {{ k + {i} }}\n}}\n\n"
        ));
    }
    let sum: Vec<String> = (0..n)
        .map(|i| format!("tag{i}(\"a{i}\", down({i}), \"b{i}\")"))
        .collect();
    let body = format!(
        "    let t = {};\n    let _ = io.println(ctx, \"${{t}}\").ignore();\n",
        sum.join(" + ")
    );
    (items, body, n * (n - 1))
}

/// **A constant argument is written where the callee reads it, and a literal
/// takes no counts.** Each literal was stored in the caller's frame, copied
/// into the callee's, and released after the call, though a literal string
/// is immortal. The constant handed to `down` was copied too. Now the call
/// writes each constant into the callee's frame itself, and nothing releases
/// a literal.
#[test]
fn constant_arguments_are_written_where_the_callee_reads_them() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let holes = |n: usize| {
        let (items, body, printed) = literals_around_calls(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        let all = run.all();
        (
            work_count(&all, "holes patched").unwrap(),
            work_count(&all, "holes copying arguments").unwrap(),
        )
    };
    let ((few, few_copied), (many, many_copied)) = (holes(8), holes(24));
    // Each call's copies were six holes. The three left copy `down`'s answer,
    // which is no constant.
    let copied = (many_copied - few_copied) / 16.0;
    assert!(
        copied <= 3.0,
        "16 more calls patched {copied:.1} more holes each copying arguments \
         ({few_copied} at 8, {many_copied} at 24)"
    );
    // Each function and its call were 70.4 holes, 6 of them releasing the two
    // literals.
    let patched = (many - few) / 16.0;
    assert!(
        patched < 62.0,
        "16 more calls patched {patched:.1} more holes each ({few} at 8, {many} at 24)"
    );
}

/// `n` functions each called with a struct and an enum built in the call,
/// and once more with constant ones, with a `main` that prints the sum of
/// their answers. Answers the items, the body and what it prints.
fn records_built_for_calls(n: usize) -> (String, String, usize) {
    let mut items = String::from(
        "fn down(n: Int): Int {\n    if (n <= 0) { 0 } else { 1 + down(n - 1) }\n}\n\n\
         struct Pair {\n    a: Int,\n    b: Int,\n}\n\n\
         enum Step {\n    By(Int),\n    Stay,\n}\n\n",
    );
    for i in 0..n {
        items.push_str(&format!(
            "fn take{i}(p: Pair, s: Step): Int {{\n    match (s) {{\n        \
             .By(k) => down(p.a) - p.b + k,\n        .Stay => {i},\n    }}\n}}\n\n"
        ));
    }
    let sum: Vec<String> = (0..n)
        .map(|i| {
            format!(
                "take{i}(Pair {{ a: down({i}) + 1, b: down(1) }}, Step.By({i})) \
                 + take{i}(Pair {{ a: 1, b: 1 }}, Step.Stay)"
            )
        })
        .collect();
    let body = format!(
        "    let t = {};\n    let _ = io.println(ctx, \"${{t}}\").ignore();\n",
        sum.join(" + ")
    );
    (items, body, n * (n - 1) + n * (n - 1) / 2)
}

/// **A record built for a call is built in the callee's frame.** A struct or
/// an enum made only to be passed was built in the caller's frame and copied
/// into the callee's. Now it is built where the callee reads it.
#[test]
fn records_built_for_calls_are_built_where_the_callee_reads_them() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let holes = |n: usize| {
        let (items, body, printed) = records_built_for_calls(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        let all = run.all();
        (
            work_count(&all, "holes patched").unwrap(),
            work_count(&all, "holes copying arguments").unwrap(),
        )
    };
    let ((few, few_copied), (many, many_copied)) = (holes(8), holes(24));
    // Each function's two calls copied 12 holes of arguments.
    let copied = (many_copied - few_copied) / 16.0;
    assert!(
        copied <= 3.0,
        "16 more functions patched {copied:.1} more holes each copying arguments \
         ({few_copied} at 8, {many_copied} at 24)"
    );
    // Each function and its two calls were 97 holes.
    let patched = (many - few) / 16.0;
    assert!(
        patched < 90.0,
        "16 more functions patched {patched:.1} more holes each ({few} at 8, {many} at 24)"
    );
}

/// `n` structs of their own type, each pair of them mapped through a closure
/// that reads both fields, with a `main` that prints the sum of the mapped
/// lists' lengths. Answers the items, the body and what it prints.
fn items_mapped_by_closures(n: usize) -> (String, String, usize) {
    let items: String = (0..n)
        .map(|i| format!("struct Item{i} {{\n    a: Int,\n    b: Str,\n}}\n\n"))
        .collect();
    let sum: Vec<String> = (0..n)
        .map(|i| {
            format!(
                "[Item{i} {{ a: t, b: \"x{i}\" }}, Item{i} {{ a: {i}, b: \"y\" }}]\
                 .map(ctx, fn(s) => s.a + s.b.length()).length()"
            )
        })
        .collect();
    let body = format!(
        "    let t = 3;\n    let u = {};\n    let _ = io.println(ctx, \"${{u}}\").ignore();\n",
        sum.join(" + ")
    );
    (items, body, 2 * n)
}

/// **A closure's argument and answer stay in its frame.** Each list item
/// `map` hands its closure was loaded into the caller's frame and copied into
/// the closure's, and the closure's answer was copied back out before it was
/// stored. Now the item is loaded where the closure reads it, and the answer
/// stored from where the closure wrote it.
#[test]
fn closure_arguments_and_answers_stay_in_the_closures_frame() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let holes = |n: usize| {
        let (items, body, printed) = items_mapped_by_closures(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        let all = run.all();
        (
            work_count(&all, "holes copying arguments").unwrap(),
            work_count(&all, "holes copying results").unwrap(),
        )
    };
    let ((few_args, few_results), (many_args, many_results)) = (holes(8), holes(24));
    // Each type's `map` copied 6 holes of arguments: 3 were the item.
    let args = (many_args - few_args) / 16.0;
    assert!(
        args <= 3.0,
        "16 more types copied {args:.1} more holes each of arguments \
         ({few_args} at 8, {many_args} at 24)"
    );
    // And 3 of results, the closure's answer.
    let results = (many_results - few_results) / 16.0;
    assert!(
        results < 1.0,
        "16 more types copied {results:.1} more holes each of results \
         ({few_results} at 8, {many_results} at 24)"
    );
}

/// A library whose eight tests each call one function generic over a
/// `Random` context: from eight contexts that bind `Random` among other
/// effects, in other orders, or from eight of the one that binds all three.
fn random_from_contexts(shapes: bool) -> Scratch {
    let scratch = Scratch::repo("profile-context-shapes");
    scratch.write(
        "lib/spin/BUILD.buri",
        "library {\n  test { sources: [\"test/spin.buri\"] }\n}\n",
    );
    scratch.write(
        "lib/spin/lib.buri",
        "from \"core/random\" import * as random;\n\
         from \"platform/effect\" import { Random };\n\n\
         export struct Mul(Int);\n\n\
         export fn mul(k: Int): Mul {\n    Mul(k)\n}\n\n\
         impl Random for Mul {\n    \
         fn nextInt(self, low: Int, high: Int): Int {\n        (low * self.0 + high) % 1000003\n    }\n\n    \
         fn nextFloat(self): Float {\n        0.5\n    }\n}\n\n\
         fn step<C: Random>(ctx: C, n: Int): Int {\n    \
         if (n == 0) { 0 } else { random.int(ctx, n, 1) + step(ctx, n - 1) }\n}\n\n\
         export fn twice<C: Random>(ctx: C): Int {\n    step(ctx, 3) + random.int(ctx, 1, 0)\n}\n",
    );
    // `R` is where `Random` goes.
    let shaped = [
        "R",
        "R, Allocator: alloc()",
        "Allocator: alloc(), R",
        "R, Stdout: stdout()",
        "Stdout: stdout(), R",
        "Allocator: alloc(), Stdout: stdout(), R",
        "R, Allocator: alloc(), Stdout: stdout()",
        "Stdout: stdout(), R, Allocator: alloc()",
    ];
    let mut tests = "from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect\" import { Allocator, Random, Stdout };\n\
         from \"platform/effect/testing\" import { alloc, stdout };\n\
         from \"//lib/spin\" import { mul, twice };\n"
        .to_string();
    for k in 1..=8 {
        let shape = shaped[if shapes { k - 1 } else { 6 }];
        let fields = shape.replace('R', &format!("Random: mul({k})"));
        // Seven times `k`, plus three.
        tests.push_str(&format!(
            "\ntest \"shape {k}\" {{\n    assert.equal(twice(context {{ {fields} }}), {});\n}}\n",
            7 * k + 3
        ));
    }
    scratch.write("lib/spin/test/spin.buri", &tests);
    scratch
}

/// **A function generic over its caller's context has one body for every
/// context that binds the same implementations of the effects it names.**
/// Each shape of context a test held made a copy of the function and of all
/// it called with that context: tests holding eight shapes made eight copies
/// of a library function. A count of the functions instantiated, which no
/// load can move.
#[test]
fn a_function_generic_over_its_context_has_one_body_for_many_context_shapes() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let instantiated = |shapes: bool| {
        let run = random_from_contexts(shapes).run_with_env(
            &["test", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok().says("8 passed, 0 failed");
        work_count(&run.all(), "functions instantiated").unwrap()
    };
    let (many, one) = (instantiated(true), instantiated(false));
    assert!(
        many <= one,
        "eight shapes of context instantiated {many} functions, against {one} for one shape"
    );
}

/// `n` functions each handed another function's answer straight, a record and
/// an `Int`, twice, with a `main` that prints the sum of their answers. Every
/// body is too large and called too often to be inlined. Answers the items,
/// the body and what it prints.
fn answers_handed_to_calls(n: usize) -> (String, String, usize) {
    let mut items = String::from(
        "fn down(n: Int): Int {\n    if (n <= 0) { 0 } else { 1 + down(n - 1) }\n}\n\n\
         struct Pair {\n    a: Int,\n    b: Int,\n}\n\n",
    );
    for i in 0..n {
        items.push_str(&format!(
            "fn make{i}(k: Int): Pair {{\n    Pair {{ a: down(k) + down(k + 1), b: down({i}) }}\n}}\n\n\
             fn count{i}(k: Int): Int {{\n    down(k) * down(k + {i}) + 1\n}}\n\n\
             fn take{i}(n: Int, p: Pair): Int {{\n    down(n) + p.a - p.b\n}}\n\n"
        ));
    }
    let sum: Vec<String> = (0..n)
        .map(|i| format!("take{i}(count{i}(1), make{i}(t)) + take{i}(count{i}(2), make{i}(1))"))
        .collect();
    let body = format!(
        "    let t = down(2);\n    let u = {};\n    let _ = io.println(ctx, \"${{u}}\").ignore();\n",
        sum.join(" + ")
    );
    // The first `take` is (i + 2) + 5 - i, and the second (2i + 5) + 3 - i.
    let printed = (0..n).map(|i| 7 + (8 + i)).sum();
    (items, body, printed)
}

/// **A call's answer handed straight to another call is written where that
/// call reads it.** `take(count(1), make(t))` copied each answer out of its
/// callee's frame and then into `take`'s. Now `make` lays its frame out at
/// `take`'s parameter and writes its answer there.
#[test]
fn answers_handed_to_calls_are_written_where_the_callee_reads_them() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let holes = |n: usize| {
        let (items, body, printed) = answers_handed_to_calls(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch
            .run(&["run", "//app"])
            .ok()
            .says(&format!("{printed}\n"));
        let all = run.all();
        work_count(&all, "holes copying arguments").unwrap()
            + work_count(&all, "holes copying results").unwrap()
    };
    let (few, many) = (holes(8), holes(24));
    // Each index copied 42 holes, 12 of them `make`'s two answers going out
    // of its frame and into `take`'s. The rest are answers read by `+`, and
    // `count`'s, which `make`'s call comes between.
    let copied = (many - few) / 16.0;
    assert!(
        copied <= 30.0,
        "16 more indices copied {copied:.1} more holes each of arguments and results \
         ({few} at 8, {many} at 24)"
    );
}

/// `n` functions over `Int`s alone, each called twice and too large to inline,
/// beside one that compares a derived record and keeps a `Str`. Answers the
/// items, the body and what it prints.
fn plain_functions(n: usize) -> (String, String, String) {
    let mut items = String::from(
        "fn down(n: Int): Int {\n    if (n <= 0) { 0 } else { 1 + down(n - 1) }\n}\n\n\
         struct Tag(Int, Str);\n\nderive Equal for Tag;\n\n\
         fn same(t: Tag, s: Str): Bool {\n    t == Tag(down(1), s)\n}\n\n",
    );
    for i in 0..n {
        items.push_str(&format!(
            "fn step{i}(k: Int): Int {{\n    down(k) * down(k + {i}) + 1\n}}\n\n"
        ));
    }
    let sum: Vec<String> = (0..n).map(|i| format!("step{i}(1) + step{i}(2)")).collect();
    let body = format!(
        "    let u = {};\n    let s = \"tag\".repeat(ctx, 2);\n    \
         let _ = io.println(ctx, \"${{u}} ${{same(Tag(1, s), s)}} ${{same(Tag(2, s), s)}}\").ignore();\n",
        sum.join(" + ")
    );
    // step(1) is (i + 1) + 1, and step(2) is 2(i + 2) + 1.
    let printed: usize = (0..n).map(|i| (i + 2) + (2 * i + 5)).sum();
    (items, body, format!("{printed} true false\n"))
}

/// **A function with no structural call, no match and nothing borrowed costs
/// the native middle passes no walk, and `rc` reads its calls and effects in
/// one.** `derives` walked every body to replace structural calls,
/// `decision` every body to rewrite its matches, and `rc` every body for the
/// parameters it consumes. Now each walks only the bodies with something to
/// find. `rc` also walked each body once for its calls and
/// again, per round of a fixpoint, for its effects, and `derives` walked each
/// once for its structural calls and again for the types it writes.
#[test]
fn functions_with_nothing_to_derive_or_borrow_are_not_walked_for_it() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let counts = |n: usize| {
        let (items, body, printed) = plain_functions(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch.run(&["run", "//app"]).ok().says(&printed);
        let all = run.all();
        [
            work_count(&all, "bodies rewritten for derives").unwrap(),
            work_count(&all, "bodies walked for consuming uses").unwrap(),
            work_count(&all, "bodies walked for decisions").unwrap(),
            work_count(&all, "bodies walked for calls and effects").unwrap(),
            work_count(&all, "bodies walked for derives").unwrap(),
        ]
    };
    let (few, many) = (counts(8), counts(24));
    assert!(
        many[..3] == few[..3],
        "16 more `Int` functions walked more bodies: {few:?} at 8, {many:?} at 24"
    );
    // About one walk each (17 for the 16). Walking for effects apart from
    // calls, or for types apart from structural calls, made it at least two.
    for (k, what) in [(3, "its calls and effects"), (4, "derives")] {
        let walked = (many[k] - few[k]) / 16.0;
        assert!(
            walked <= 1.5,
            "each of 16 more `Int` functions was walked {walked:.1} times for {what}"
        );
    }
}

/// A function whose first statement calls a one-line function, followed by
/// `n` statements that call nothing small enough to paste.
fn early_call(n: usize) -> (String, String, String) {
    let lets: String = (1..=n)
        .map(|i| format!("    let t{i} = down(t{}) + {i};\n", i - 1))
        .collect();
    let items = format!(
        "fn down(n: Int): Int {{\n    if (n <= 0) {{ 0 }} else {{ 1 + down(n - 1) }}\n}}\n\n\
         fn twice(k: Int): Int {{\n    k * 2\n}}\n\n\
         fn long(k: Int): Int {{\n    let t0 = twice(k);\n{lets}    t{n}\n}}\n"
    );
    // Called twice, so `long` is never pasted into `main` itself.
    let body = "    let _ = io.println(ctx, \"${long(3) + long(4)}\").ignore();\n".to_string();
    // `down` of a positive number is that number, so each statement adds `i`.
    let printed = 14 + n * (n + 1);
    (items, body, format!("{printed}\n"))
}

/// **The inliner stops walking a body after the last call it could paste.**
/// A pasted body is not walked again in the same round, so nothing after the
/// last such call can change, and its statements are not walked at all.
#[test]
fn a_body_is_walked_for_inlining_only_up_to_its_last_small_call() {
    let walked = |n: usize| {
        let (items, body, printed) = early_call(n);
        let scratch = large_shape("node", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        scratch.run(&["run", "//app"]).ok().says(&printed);
        work_count(&run.all(), "nodes walked for inlining").unwrap()
    };
    let (few, many) = (walked(8), walked(40));
    assert!(
        many == few,
        "32 more statements after the last small call were walked: {few} at 8, {many} at 40"
    );
}

/// `n` structs deriving `Equal`, each compared by its own generic function: `n`
/// calls of `==` on a type parameter, and `n` more `impl`s of `Equal` they
/// may reach.
fn generic_equals(n: usize) -> (String, String) {
    let items: String = (0..n)
        .map(|i| {
            format!(
                "struct S{i}(Int);\n\nderive Equal for S{i};\n\n\
                 fn same{i}<T: Equal>(a: T, b: T): Int {{\n    \
                 if (a == b) {{ {i} }} else {{ 0 }}\n}}\n\n"
            )
        })
        .collect();
    let calls: Vec<String> = (0..n)
        .map(|i| format!("same{i}(S{i}(k), S{i}(k))"))
        .collect();
    let body = format!(
        "    let k = 3;\n    let _ = io.println(ctx, \"${{{}}}\").ignore();\n",
        calls.join(" + ")
    );
    (items, body)
}

/// **The search for endless instantiations lists a method's `impl`s once.**
/// At each call of a trait's method on a type parameter it looked through
/// every `impl` of the trait, derived ones included, for those with the
/// method: a program with `n` such calls and `n` derived `impl`s looked
/// through `n` squared. On a 48-library workspace that was a sixteenth of
/// checking. Doubling both now about doubles the `impl`s looked through.
#[test]
fn endless_search_lists_a_methods_impls_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    each_grows_linearly(
        "generic `==` on derived structs",
        &["impls sought for endless calls"],
        "native",
        generic_equals,
        32,
    );
    let (items, body) = generic_equals(4);
    let scratch = large_shape("native", &items, &body);
    scratch.run(&["run", "//app"]).ok().says("6");
}

/// A generic function comparing its own `T` once, and `n` structs of fixed
/// types, each with itself.
fn fixed_equals(n: usize) -> (String, String) {
    let structs: String = (0..n)
        .map(|i| format!("struct S{i}(Int);\n\nderive Equal for S{i};\n\n"))
        .collect();
    let checks: String = (0..n)
        .map(|i| format!("    let c{i} = if (S{i}(k) == S{i}(k)) {{ k }} else {{ 0 }};\n"))
        .collect();
    let sum: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let items = format!(
        "{structs}fn count<T: Equal>(a: T, b: T, k: Int): Int {{\n{checks}    \
         let t = if (a == b) {{ 1 }} else {{ 0 }};\n    {} + t\n}}\n",
        sum.join(" + ")
    );
    let body = "    let _ = io.println(ctx, \"${count(2, 2, 3)}\").ignore();\n".to_string();
    (items, body)
}

/// **The search for endless instantiations follows only trait calls that
/// mention a type parameter.** A call at fixed types is an edge from none of
/// the caller's parameters, whichever `impl` it runs, yet each was taken apart
/// into the `impl`s it could reach. However many fixed comparisons the generic
/// function makes, the search follows its one call at `T`.
#[test]
fn endless_search_follows_only_trait_calls_on_type_parameters() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = fixed_equals(16);
    let followed = counted_work(
        "native",
        &items,
        &body,
        "trait calls followed for endless calls",
    );
    assert_eq!(followed, Some(1.0), "16 fixed comparisons and one at `T`");
    let scratch = large_shape("native", &items, &body);
    scratch.run(&["run", "//app"]).ok().says("49");
}

/// **A build frees none of what it compiled once it has answered.** The
/// system takes the whole heap back at exit, so freeing the checked program
/// first was work nobody saw. `BURI_FREE_AT_EXIT=1` frees it anyway, for a
/// leak checker run over the toolchain, and the build is the same either way.
#[test]
fn a_build_leaves_what_it_compiled_to_the_exit() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let (items, body) = many_instantiated_types(20);
    let scratch = large_shape("native", &items, &body);
    let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
    let build = |env: &[(&str, &str)]| {
        let env = [&[("BURI_PROFILE", "1")], env].concat();
        let run = scratch.run_with_env(&["build", "//app", "--force"], &env);
        run.ok();
        let freed = work_count(&run.all(), "values freed at exit");
        (freed, std::fs::read(&binary).unwrap())
    };
    let (left, left_binary) = build(&[]);
    let (freed, freed_binary) = build(&[("BURI_FREE_AT_EXIT", "1")]);
    assert_eq!(left, Some(0.0), "a build freed what it compiled at exit");
    assert!(freed > Some(0.0), "BURI_FREE_AT_EXIT=1 freed nothing");
    assert!(
        left_binary == freed_binary,
        "freeing at exit built a different binary"
    );
}

/// **A test run frees none of what it compiled once it has answered**, and
/// `BURI_FREE_AT_EXIT=1` frees it all, with the same verdicts either way.
#[test]
fn a_test_run_leaves_what_it_compiled_to_the_exit() {
    let scratch = repo();
    let test = |env: &[(&str, &str)]| {
        let env = [&[("BURI_PROFILE", "1")], env].concat();
        let run = scratch.run_with_env(&["test", "//...", "--force"], &env);
        run.ok();
        assert_eq!(
            run.tests_passed(),
            1,
            "the suite did not run:\n{}",
            indent(&run.all())
        );
        work_count(&run.all(), "values freed at exit")
    };
    assert_eq!(
        test(&[]),
        Some(0.0),
        "a test run freed what it compiled at exit"
    );
    assert!(
        test(&[("BURI_FREE_AT_EXIT", "1")]) > Some(0.0),
        "BURI_FREE_AT_EXIT=1 freed nothing"
    );
}

/// A repository of `n` suites, each a library with one test.
fn many_suites(n: usize) -> Scratch {
    let scratch = Scratch::repo("many_suites");
    for i in 0..n {
        scratch.write(
            &format!("lib/s{i}/BUILD.buri"),
            "library {\n  test { sources: [\"test/t.buri\"] }\n}\n",
        );
        scratch.write(
            &format!("lib/s{i}/lib.buri"),
            &format!("export fn f(): I64 {{ {i} }}\n"),
        );
        scratch.write(
            &format!("lib/s{i}/test/t.buri"),
            &format!(
                "from \"//lib/s{i}\" import {{ f }};\n\
                 from \"core/testing/assert\" import * as assert;\n\
                 \ntest \"f answers\" {{\n  assert.equal(f(), {i});\n}}\n"
            ),
        );
    }
    scratch
}

/// **Each test process costs `buri` under 0.7M instructions to start and
/// reap.** Starting a process from `buri`, with its threads, its memory and a
/// round's cache entries held open, cost it about 1.35M on macOS, and 3M in a
/// large repository. A launcher process that holds only the runners' streams
/// starts them now, for about 0.35M. The difference between a run of 110
/// suites and one of 10, a process each, cancels what every run pays alike.
#[test]
fn a_test_process_costs_buri_little_to_start() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let run = |n: usize| {
        let scratch = many_suites(n);
        let run = scratch.run_with_env(
            &["test", "//...", "--color=never"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        let report = run.all();
        let processes = work_count(&report, "test processes")?;
        Some((phase_table(&report)?["run"], processes))
    };
    let (Some((few, few_processes)), Some((many, many_processes))) = (run(10), run(110)) else {
        return;
    };
    let each = (many - few) / (many_processes - few_processes);
    assert!(
        each < 0.7,
        "each test process cost `run` {each:.2} M instructions ({few:.1} M for \
         {few_processes} processes, {many:.1} M for {many_processes})"
    );
}

/// **What `buri` hands a test process doesn't grow with the suite's tests.**
/// Each process of a suite was handed a seed for every test its binary held,
/// about 40 bytes a test, so a suite of thousands of tests wrote hundreds of
/// kilobytes to the launcher for every process it started. One seed, the
/// suite's own, now stands for all of its tests.
#[test]
fn a_test_process_is_handed_the_same_however_many_tests() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let scratch = Scratch::repo("many_tests");
    scratch.write(
        "lib/m/BUILD.buri",
        "library {\n  test { sources: [\"test/t.buri\"] }\n}\n",
    );
    scratch.write("lib/m/lib.buri", "export fn f(n: I64): I64 { n + 1 }\n");
    let mut tests = String::from(
        "from \"//lib/m\" import { f };\nfrom \"core/testing/assert\" import * as assert;\n",
    );
    for i in 0..400 {
        tests.push_str(&format!(
            "\ntest \"f {i}\" {{\n  assert.equal(f({i}), {});\n}}\n",
            i + 1
        ));
    }
    scratch.write("lib/m/test/t.buri", &tests);
    let run = scratch.run_with_env(
        &["test", "//...", "--color=never"],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    let report = run.all();
    assert!(
        report.contains("400 passed, 0 failed"),
        "every test passes:\n{report}"
    );
    let (Some(processes), Some(bytes)) = (
        work_count(&report, "test processes"),
        work_count(&report, "bytes handed to test processes"),
    ) else {
        return;
    };
    let each = bytes / processes;
    assert!(
        each < 2000.0,
        "each test process was handed {each:.0} bytes ({bytes} for {processes} processes)"
    );
}

/// A parameter read whole and in pieces at the bottom of `n` nested `if`s,
/// so `split.rs` finds no place to take it apart.
fn nested_whole_and_pieces(n: usize) -> (String, String) {
    let mut inner = String::from("size(P { a: r.b, b: r.a }, r)");
    for i in (0..n).rev() {
        inner = format!("if (k > {i}) {{ {inner} }} else {{ {i} }}");
    }
    let items = format!(
        "struct P {{\n    a: Str,\n    b: Str,\n}}\n\n\
         fn size(x: P, y: P): Int {{\n    x.a.length() + y.b.length()\n}}\n\n\
         fn deep(r: P, k: Int): Int {{\n    {inner}\n}}\n"
    );
    let body = String::from(
        "    let _ = io.println(ctx, \"${deep(P { a: \"x\", b: \"yy\" }, 3)}\").ignore();\n",
    );
    (items, body)
}

/// **Finding where to take a local apart is linear in how deep it is read.**
/// A local read whole and in pieces is taken apart only where it is read in
/// pieces. The search for that place counted the local's reads again at
/// every level it went down, so reads at the bottom of `n` nested `if`s were
/// counted `n` times.
#[test]
fn finding_where_to_take_a_local_apart_is_linear_in_how_deep_it_is_read() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    grows_linearly(
        "finding where to take apart a local read at the bottom of nested `if`s",
        |n| {
            let (items, body) = nested_whole_and_pieces(n);
            counted_work("native", &items, &body, "nodes tallied for splits")
        },
        50,
    );
}

/// `n` functions alike, each calling the one before, and a `main` printing
/// what the last answers at `n`: `n`.
fn chained(n: usize) -> (String, String) {
    let mut items = String::from("fn f0(k: Int): Int {\n    k\n}\n\n");
    for i in 1..n {
        items.push_str(&format!(
            "fn f{i}(k: Int): Int {{\n    if (k <= 0) {{ 0 }} else {{ f{}(k - 1) + 1 }}\n}}\n\n",
            i - 1
        ));
    }
    let body = format!(
        "    let _ = io.println(ctx, \"${{f{}({n})}}\").ignore();\n",
        n - 1
    );
    (items, body)
}

/// **The stencil backend clears its block-stamped tables for the largest
/// function, not for every function.** Where each value is read in the block
/// at hand is a row per value that names its block by a stamp no block of
/// another function shares, so the rows one function left are never read as
/// the next one's, and only a function with more values than any before it
/// clears rows. Twice as many functions alike clear about as many, where
/// clearing for each function would clear twice as many. Both programs run.
#[test]
fn the_stencil_backend_clears_its_block_stamped_rows_once_not_once_a_function() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::profile", &why);
        return;
    }
    let cleared = |n: usize| {
        let (items, body) = chained(n);
        let scratch = large_shape("native", &items, &body);
        let run = scratch.run_with_env(
            &["build", "//app"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        let binary = scratch.path(&format!(".buri/out/native/{}/app/app", host_variant()));
        let ran = std::process::Command::new(binary).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), format!("{n}\n"));
        work_count(&run.all(), "stamped rows cleared").unwrap()
    };
    let (small, large) = (cleared(100), cleared(200));
    assert!(small > 0.0, "the stamped tables are in use");
    assert!(
        large < small * 1.25,
        "twice the functions, about as many rows cleared: {small} and {large}"
    );
}

/// **A program shared with others works out its unkeyed reads once for all
/// its outputs.** Each output of a program in a build of several looked
/// every file its program reads up among its rules' files again.
#[test]
fn a_shared_program_looks_its_reads_up_once_for_all_outputs() {
    let looked_up = |outputs: usize| {
        let scratch = Scratch::repo("profile-shared-program-outputs");
        for name in ["a", "b"] {
            let outputs: Vec<String> = (0..outputs)
                .map(|i| format!("{{ platform: \"node\", artifact_name: \"{name}{i}\" }}"))
                .collect();
            scratch.write(
                &format!("cmd/{name}/BUILD.buri"),
                &format!("binary {{\n    outputs: [{}]\n}}\n", outputs.join(", ")),
            );
            scratch.write(
                &format!("cmd/{name}/main.buri"),
                "from \"node\" import { NodeHost };\n\n\
                 export fn main(host: NodeHost): Result<(), Str> {\n    .Ok(())\n}\n",
            );
        }
        let run = scratch.run_with_env(
            &["build", "//..."],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        run.ok();
        work_count(&run.all(), "read paths looked up")
    };
    let one = looked_up(1);
    assert!(one > Some(0.0), "no read was looked up");
    assert_eq!(looked_up(3), one, "read paths looked up");
}

/// **A cross build walks each body once to find the call its runtime lacks.**
/// The search widened from the runtime's operations through the library a
/// round at a time, and walked every body again each round. Now one walk
/// notes every call, so `n` more functions are `n` more bodies walked.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
fn a_cross_build_walks_each_body_once_for_its_missing_call() {
    let walked = |n: usize| {
        let scratch = Scratch::repo("profile-cross-missing-call");
        scratch.write(
            "cmd/actor/BUILD.buri",
            "binary {\n    outputs: [{ platform: \"native\", variant: \"linux-x86_64\" }]\n}\n",
        );
        let helpers: String = (1..=n)
            .map(|i| format!("fn h{i}(x: Int): Int {{\n    h{}(x) + 1\n}}\n\n", i - 1))
            .collect();
        scratch.write(
            "cmd/actor/main.buri",
            &format!(
                "from \"core/actor\" import * as actor;\n\
                 from \"native\" import {{ NativeHost }};\n\
                 from \"platform/effect\" import {{ Allocator, Tasks }};\n\n\
                 fn h0(x: Int): Int {{\n    x\n}}\n\n{helpers}\
                 export fn main(host: NativeHost): Result<(), Str> {{\n    \
                 let ctx = context {{ Allocator: host.alloc, Tasks: host.tasks }};\n    \
                 let counter = actor.start(ctx, actor.Actor {{\n        \
                 state: 0,\n        \
                 step: fn(_c, total, n) => actor.Stepped {{ state: total + n, answer: total + n }},\n        \
                 onStop: .None,\n    }});\n    \
                 match (counter.sendMessage(ctx, h{n}(2))) {{\n        \
                 .Ok(_n) => .Ok(()),\n        \
                 .Err(_e) => .Err(\"the actor stopped\"),\n    }}\n}}\n"
            ),
        );
        let run = scratch.run_with_env(
            &["build", "//cmd/actor", "--output=native/linux-x86_64"],
            &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
        );
        let all = run.all();
        assert!(
            all.contains("[cross-networking-unavailable]"),
            "{}",
            indent(&all)
        );
        work_count(&all, "bodies walked for cross calls")
    };
    let n = 20;
    let (Some(small), Some(large)) = (walked(0), walked(n)) else {
        return;
    };
    assert!(small > 0.0, "no body was walked");
    assert!(
        large - small <= n as f64,
        "{small} bodies walked, and {large} with {n} functions more"
    );
}

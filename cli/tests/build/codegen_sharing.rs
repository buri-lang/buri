//! Codegen shared across programs: a unit two programs compile alike is
//! compiled by the first and restored by the second, closures included.
use crate::harness::*;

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

/// A library of closures, each capturing its parent's parameter. Each program
/// calls `scaled` twice, so `inline` leaves it in the library's unit.
const SHARED: &str = "export fn apply(f: fn(Int) => Int, x: Int): Int {\n    f(x)\n}\n\n\
     export fn scaled(k: Int, x: Int): Int {\n    apply(fn(y) => y * k, x)\n}\n\n\
     export fn shifted(k: Int, x: Int): Int {\n    apply(fn(y) => y + k, x)\n}\n";

/// A native program over `//lib/shared` whose `main` prints `body`, an `Int`,
/// after defining `items`.
fn program(items: &str, body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/shared\" import {{ apply, scaled, shifted }};\n\n{items}\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// `//cmd/a` with one closure of its own, `//cmd/b` with three, and both over
/// `//lib/shared`.
fn repo(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    let binary = format!(
        "binary {{\n  dependencies: [\"//lib/shared\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
        host_variant()
    );
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/shared/lib.buri", SHARED);
    scratch.write("cmd/a/BUILD.buri", &binary);
    scratch.write(
        "cmd/a/main.buri",
        &program(
            "",
            "apply(fn(y) => y - 1, scaled(3, scaled(1, shifted(2, 5))))",
        ),
    );
    scratch.write("cmd/b/BUILD.buri", &binary);
    scratch.write("cmd/b/main.buri", &b_main(10));
    scratch
}

/// `//cmd/b`'s source, its first closure adding `n`.
fn b_main(n: i64) -> String {
    program(
        "fn twice(k: Int, x: Int): Int {\n    apply(fn(y) => y * 2 + k, x)\n}\n",
        &format!(
            "apply(fn(y) => y + {n}, twice(1, apply(fn(y) => y * y, scaled(1, scaled(1, shifted(1, 2))))))"
        ),
    )
}

/// A profiled build of `label`, `release` or not: its objects compiled and
/// restored.
fn build(scratch: &Scratch, label: &str, release: bool) -> (u64, u64) {
    let mut args = vec!["build"];
    if release {
        args.push("--release");
    }
    args.push(label);
    let run = scratch.run_with_env(&args, &[("BURI_PROFILE", "1")]);
    run.ok();
    let all = run.all();
    let count = |name: &str| -> u64 {
        all.lines()
            .find_map(|l| l.strip_prefix(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no `{name}` count in\n{}", indent(&all)))
            .parse()
            .unwrap()
    };
    (count("objects compiled"), count("objects restored"))
}

/// What the program at `package` prints, as its last build left it.
fn printed(scratch: &Scratch, package: &str) -> String {
    let name = package.rsplit('/').next().unwrap();
    let binary = scratch.path(&format!(
        ".buri/out/native/{}/{package}/{name}",
        host_variant()
    ));
    let ran = std::process::Command::new(&binary)
        .output()
        .unwrap_or_else(|e| panic!("{}: {e}", binary.display()));
    String::from_utf8_lossy(&ran.stdout).into_owned()
}

/// Whether this toolchain can build `--release` natively.
fn has_release(scratch: &Scratch) -> bool {
    let run = scratch.run(&["build", "--release", "//cmd/a"]);
    if run.stderr.contains("built without `backend-llvm`") {
        run.exits(1);
        return false;
    }
    run.ok();
    true
}

/// **A second program restores the units it shares with the first.** Both
/// reach `//lib/shared`, its closures and the same standard library, and
/// differ in `main` alone, so `//cmd/b` compiles one object and restores the
/// rest, however many closures each program holds. Release too, when the
/// toolchain has the optimizing backend.
#[test]
fn a_second_program_restores_the_units_it_shares_with_the_first() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing");
    let (a_compiled, a_restored) = build(&scratch, "//cmd/a", false);
    assert!(a_compiled > 1, "//cmd/a compiled {a_compiled} objects");
    assert_eq!(a_restored, 0);
    let (b_compiled, b_restored) = build(&scratch, "//cmd/b", false);
    assert_eq!(
        (b_compiled, b_restored),
        (1, a_compiled - 1),
        "//cmd/b compiled its own main and restored the rest"
    );
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");

    if !has_release(&scratch) {
        return;
    }
    let (b_compiled, b_restored) = build(&scratch, "//cmd/b", true);
    // `//cmd/b`'s main, and the glue every unit's asks decide.
    assert_eq!(b_compiled, 2, "{b_restored} restored");
    assert!(b_restored > 0);
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");
}

/// **A closure edited in one unit recompiles that unit alone.** Adding a
/// lambda to `//lib/shared` renames no closure in any other unit, so
/// `//cmd/b` compiles the library's unit and restores its `main`, and
/// `//cmd/a` then restores everything, the edited library included. Adding one
/// to `//cmd/b`'s `main` recompiles that `main` alone.
#[test]
fn editing_a_closure_recompiles_only_its_unit() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-edit");
    build(&scratch, "//cmd/a", false);
    build(&scratch, "//cmd/b", false);

    scratch.edit(
        "lib/shared/lib.buri",
        "apply(fn(y) => y * k, x)",
        "apply(fn(y) => y * k, x + apply(fn(z) => z * 0, x))",
    );
    let (compiled, restored) = build(&scratch, "//cmd/b", false);
    assert_eq!(compiled, 1, "{restored} restored");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");
    let (compiled, _) = build(&scratch, "//cmd/a", false);
    assert_eq!(compiled, 0);
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");

    scratch.write(
        "cmd/b/main.buri",
        &program(
            "fn twice(k: Int, x: Int): Int {\n    apply(fn(y) => y * 2 + k, x)\n}\n",
            "apply(fn(y) => y + 10, apply(fn(y) => y * 3, twice(1, apply(fn(y) => y * y, \
             scaled(1, scaled(1, shifted(1, 2)))))))",
        ),
    );
    let (compiled, restored) = build(&scratch, "//cmd/b", false);
    assert_eq!(compiled, 1, "{restored} restored");
    assert_eq!(printed(&scratch, "cmd/b"), "67\n");
}

/// **Closures written alike in different parents stay apart.** Two modules
/// each define `adder` around the same closure, one generic function holds a
/// closure for two types, and a closure sits inside another: the program links,
/// and each parent runs its own code, natively and in release.
#[test]
fn closures_with_the_same_body_in_different_parents_stay_apart() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = Scratch::repo("codegen-sharing-alike");
    scratch.write(
        "cmd/c/BUILD.buri",
        &format!(
            "binary {{\n  sources: [\"one.buri\", \"two.buri\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
            host_variant()
        ),
    );
    let adder =
        "export fn adder(k: Int, x: Int): Int {\n    let f = fn(y) => y + k;\n    f(x)\n}\n";
    scratch.write("cmd/c/one.buri", adder);
    scratch.write("cmd/c/two.buri", &adder.replace("f(x)", "f(x * 100)"));
    scratch.write(
        "cmd/c/main.buri",
        "from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"native\" import { NativeHost };\n\
         from \"core/io\" import * as io;\n\
         from \"//cmd/c/one.buri\" import * as one;\n\
         from \"//cmd/c/two.buri\" import * as two;\n\n\
         fn pick<T: Equal>(a: T, b: T, first: Bool): T {\n    \
         let f = fn(p) => if (p) { a } else { b };\n    f(first)\n}\n\n\
         fn nested(k: Int): Int {\n    \
         let outer = fn(x) => {\n        let inner = fn(y) => y * k;\n        inner(x) + 1\n    };\n    \
         outer(3)\n}\n\n\
         export fn main(host: NativeHost): Result<(), Str> {\n    \
         let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n    \
         let word = pick(\"x\", \"y\", true);\n    \
         let _ = io.println(ctx, \"${one.adder(1, 2)} ${two.adder(1, 2)} ${pick(4, 5, false)} \
         ${word} ${nested(7)}\").ignore();\n    \
         .Ok(())\n}\n",
    );
    let want = "3 201 5 x 22\n";
    scratch.run(&["build", "//cmd/c"]).ok();
    let ran = std::process::Command::new(
        scratch.path(&format!(".buri/out/native/{}/cmd/c/c", host_variant())),
    )
    .output()
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), want);

    let release = scratch.run(&["build", "--release", "//cmd/c"]);
    if release.stderr.contains("built without `backend-llvm`") {
        release.exits(1);
        return;
    }
    release.ok();
    let ran = std::process::Command::new(
        scratch.path(&format!(".buri/out/native/{}/cmd/c/c", host_variant())),
    )
    .output()
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), want);
}

/// The `codegen` lines of an `--explain` build's output.
fn codegen_lines(out: &str) -> Vec<&str> {
    out.lines().filter(|l| l.contains(" codegen //")).collect()
}

/// **One build says the same of a shared unit, whichever program got to it
/// first.** Built together, `//cmd/a` and `//cmd/b` emit each unit they share
/// once, and both report it `run`, because this build ran it. The profile
/// counts each emitted unit once, and the next build restores every unit.
#[test]
fn programs_built_together_report_a_shared_unit_alike() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-together");
    let cold = scratch.run_with_env(&["build", "--explain", "//..."], &[("BURI_PROFILE", "1")]);
    cold.ok();
    let all = cold.all();
    let codegen = codegen_lines(&all);
    assert!(
        codegen.iter().all(|l| l.starts_with("run ")),
        "{}",
        indent(&all)
    );
    let mut keys: Vec<&str> = codegen
        .iter()
        .filter_map(|l| l.rsplit(' ').next())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert!(
        keys.len() < codegen.len(),
        "nothing shared:\n{}",
        indent(&all)
    );
    let compiled = all
        .lines()
        .find_map(|l| l.strip_prefix("objects compiled "))
        .unwrap_or_else(|| panic!("no count in\n{}", indent(&all)));
    assert_eq!(compiled, keys.len().to_string(), "{}", indent(&all));

    let warm = scratch.run(&["build", "--explain", "//..."]);
    warm.ok();
    let again = codegen_lines(&warm.stdout);
    assert_eq!(again.len(), codegen.len(), "{}", indent(&warm.stdout));
    assert!(
        again.iter().all(|l| l.starts_with("cached ")),
        "{}",
        indent(&warm.stdout)
    );
}

/// One build of `labels`, one program at a time, profiled: its counts by name.
fn counted_build(scratch: &Scratch, labels: &[&str]) -> std::collections::HashMap<String, u64> {
    let mut args = vec!["build"];
    args.extend_from_slice(labels);
    let run = scratch.run_with_env(&args, &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")]);
    run.ok();
    run.all()
        .lines()
        .filter_map(|l| {
            let (name, n) = l.rsplit_once(' ')?;
            Some((name.to_string(), n.parse().ok()?))
        })
        .collect()
}

/// The executable `package`'s last build left.
fn executable(scratch: &Scratch, package: &str) -> Vec<u8> {
    let name = package.rsplit('/').next().unwrap();
    std::fs::read(scratch.path(&format!(
        ".buri/out/native/{}/{package}/{name}",
        host_variant()
    )))
    .unwrap()
}

/// **Programs built together skip lowering the units they share, and build the
/// same executables as alone.** `//cmd/b` restores `//lib/shared` and the
/// standard library it shares with `//cmd/a` without lowering them again. Each
/// executable is byte for byte the one a build of that program alone makes, and
/// prints the same.
#[test]
fn programs_built_together_skip_lowering_what_they_share() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-unlowered");
    let together = counted_build(&scratch, &["//..."]);
    let skipped = together.get("units restored before lowering").copied();
    assert!(skipped.unwrap_or(0) > 0, "{together:?}");
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");
    let (a, b) = (executable(&scratch, "cmd/a"), executable(&scratch, "cmd/b"));

    for (package, built) in [("cmd/a", a), ("cmd/b", b)] {
        scratch.run(&["clean"]).ok();
        let alone = counted_build(&scratch, &[&format!("//{package}")]);
        assert_eq!(alone.get("units restored before lowering"), Some(&0));
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
}

/// **Programs built together read each object they share from the cache once.**
/// A cold build of `//...` restores what `//cmd/b` shares with `//cmd/a` from
/// the objects `//cmd/a` stored, and opens no cache entry to do it. After an
/// edit to each `main`, a second build opens each object it reads back once,
/// though both programs read it.
#[test]
fn programs_built_together_open_each_stored_object_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-opened");
    let cold = counted_build(&scratch, &["//..."]);
    assert!(
        cold.get("objects restored").copied().unwrap_or(0) > 0,
        "{cold:?}"
    );
    assert_eq!(cold.get("cache entries opened"), Some(&0), "{cold:?}");
    for package in ["cmd/a", "cmd/b"] {
        let main = format!("{package}/main.buri");
        let source = std::fs::read_to_string(scratch.path(&main)).unwrap();
        scratch.write(&main, &format!("// edited\n{source}"));
    }
    let warm = counted_build(&scratch, &["//..."]);
    let opened = warm.get("cache entries opened").copied().unwrap_or(0);
    let restored = warm.get("objects restored").copied().unwrap_or(0);
    assert!(opened > 0 && opened * 2 <= restored, "{warm:?}");
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");
}

/// **Under a low open-file limit, a build holds fewer objects open and builds
/// the same.** With `ulimit -n 8`, a cold build of `//...` opens again some
/// of the objects it stored, and each executable is byte for byte the one an
/// unlimited build makes.
#[test]
fn a_build_under_a_low_open_file_limit_opens_objects_again() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-low-limit");
    counted_build(&scratch, &["//..."]);
    let unlimited = [executable(&scratch, "cmd/a"), executable(&scratch, "cmd/b")];
    scratch.run(&["clean"]).ok();
    let limited = scratch.path(".buri-limited");
    std::fs::write(
        &limited,
        format!("#!/bin/sh\nulimit -n 8\nexec '{}' \"$@\"\n", buri()),
    )
    .unwrap();
    std::fs::set_permissions(
        &limited,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let run = scratch.run_as(
        &limited,
        &["build", "//..."],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    run.ok();
    let opened = run
        .all()
        .lines()
        .find_map(|l| l.strip_prefix("cache entries opened ")?.parse::<u64>().ok());
    assert!(opened.is_some_and(|n| n > 0), "{}", run.all());
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");
    assert!(executable(&scratch, "cmd/a") == unlimited[0]);
    assert!(executable(&scratch, "cmd/b") == unlimited[1]);
}

/// A native program over `//lib/shared` and the libraries in `imports` whose
/// `main` prints `body`, an `Int`. With `fan_out`, `main` adds a parallel sum
/// of four steps first, so the program shares counts across threads.
fn fanning_program(imports: &str, body: &str, fan_out: bool) -> String {
    let (effects, tasks, sum) = if fan_out {
        (
            "Allocator, Stdout, Tasks",
            "from \"core/list\" import * as list;\nfrom \"core/tasks\" import * as tasks;\n",
            "tasks.parallel(ctx, list.range(ctx, 0, 4), fn(c, i, x) => x + i)\
             .fold(fn(a, y) => a + y, 0) + ",
        )
    } else {
        ("Allocator, Stdout", "", "")
    };
    let tasks_field = if fan_out { ", Tasks: host.tasks" } else { "" };
    format!(
        "from \"platform/effect\" import {{ {effects} }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n{tasks}\
         from \"//lib/shared\" import {{ scaled, shifted }};\n{imports}\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout{tasks_field} }};\n    \
         let _ = io.println(ctx, \"${{{sum}{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// **A program restores the units an earlier program like it stored, and
/// lowers the ones only a different program stored.** In one build, `//cmd/a`
/// fans out, `//cmd/b` doesn't, and `//cmd/c` fans out. `//cmd/c` restores the
/// units it shares with `//cmd/a`, and lowers and compiles `//lib/extra`, whose
/// object only `//cmd/b` stored. Every executable prints the same and is byte
/// for byte the one a build of that program alone makes.
#[test]
fn a_unit_only_a_different_program_stored_is_lowered_again() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = Scratch::repo("codegen-sharing-mixed");
    let binary = |dependencies: &str| {
        format!(
            "binary {{\n  dependencies: [{dependencies}]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
            host_variant()
        )
    };
    let library = "library {\n  visibility: [\"//visibility:public\"]\n}\n";
    scratch.write("lib/shared/BUILD.buri", library);
    scratch.write("lib/shared/lib.buri", SHARED);
    scratch.write("lib/extra/BUILD.buri", library);
    scratch.write(
        "lib/extra/lib.buri",
        "export fn mixed(k: Int, x: Int): Int {\n    (x * 7 + k) % 1013\n}\n",
    );
    let extra = "from \"//lib/extra\" import { mixed };\n";
    let both = "mixed(1, mixed(2, scaled(3, scaled(1, shifted(2, 5)))))";
    let shared = "\"//lib/shared\"";
    let with_extra = "\"//lib/shared\", \"//lib/extra\"";
    for (package, dependencies, imports, body, fan_out) in [
        (
            "cmd/a",
            shared,
            "",
            "scaled(3, scaled(1, shifted(2, 5)))",
            true,
        ),
        ("cmd/b", with_extra, extra, both, false),
        ("cmd/c", with_extra, extra, both, true),
    ] {
        scratch.write(&format!("{package}/BUILD.buri"), &binary(dependencies));
        scratch.write(
            &format!("{package}/main.buri"),
            &fanning_program(imports, body, fan_out),
        );
    }

    let together = counted_build(&scratch, &["//..."]);
    let skipped = together.get("units restored before lowering").copied();
    assert!(skipped.unwrap_or(0) > 0, "{together:?}");
    let mut built = Vec::new();
    for (package, want) in [("cmd/a", "33\n"), ("cmd/b", "31\n"), ("cmd/c", "43\n")] {
        assert_eq!(printed(&scratch, package), want, "//{package}");
        built.push((package, executable(&scratch, package)));
    }
    for (package, built) in built {
        scratch.run(&["clean"]).ok();
        counted_build(&scratch, &[&format!("//{package}")]);
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
}

/// A native program over `//lib/shared` whose `main` starts an actor and
/// stops it, then prints `body`, an `Int`. Its values cross tasks, but it
/// never runs two at once, so its counts aren't shared.
fn actor_program(body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout, Tasks }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/actor\" import * as actor;\n\
         from \"core/actor\" import {{ Actor, Stepped }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/shared\" import {{ scaled, shifted }};\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};\n    \
         let held = actor.start(ctx, Actor {{\n        \
         state: 0,\n        \
         step: fn(_c, state, message: Int) => Stepped {{ state, answer: message }},\n    \
         }});\n    \
         let _ = held.stop(ctx).ignore();\n    \
         let _ = io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// **A program lowers each function once, even when it can't restore what an
/// unlike program stored.** In one build, `//cmd/a` fans out and `//cmd/b`
/// starts an actor, which crosses tasks without fanning out, so `//cmd/b`
/// restores none of the units the two share. Together they lower or restore as
/// many function bodies as the two built alone, and each executable is byte for
/// byte the one a build of that program alone makes.
#[test]
fn a_program_that_cant_restore_what_an_unlike_program_stored_lowers_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = unlike_programs("codegen-sharing-unlike");

    let lowered = "function bodies lowered";
    let together = counted_build(&scratch, &["//..."]);
    assert_eq!(printed(&scratch, "cmd/a"), "33\n");
    assert_eq!(printed(&scratch, "cmd/b"), "21\n");
    let built = [
        ("cmd/a", executable(&scratch, "cmd/a")),
        ("cmd/b", executable(&scratch, "cmd/b")),
    ];
    let mut alone = 0;
    for (package, built) in built {
        scratch.run(&["clean"]).ok();
        let counts = counted_build(&scratch, &[&format!("//{package}")]);
        alone += counts.get(lowered).copied().unwrap_or(0);
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
    assert!(alone > 0, "{together:?}");
    let made = together.get(lowered).copied().unwrap_or(0)
        + together
            .get("functions restored from another program")
            .copied()
            .unwrap_or(0);
    assert_eq!(made, alone, "{together:?}");
}

/// A repository whose `//cmd/a` fans out and whose `//cmd/b` starts an actor,
/// each over `//lib/shared`, printing 33 and 21.
fn unlike_programs(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    let binary = format!(
        "binary {{\n  dependencies: [\"//lib/shared\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
        host_variant()
    );
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/shared/lib.buri", SHARED);
    let body = "scaled(3, scaled(1, shifted(2, 5)))";
    for (package, main) in [
        ("cmd/a", fanning_program("", body, true)),
        ("cmd/b", actor_program(body)),
    ] {
        scratch.write(&format!("{package}/BUILD.buri"), &binary);
        scratch.write(&format!("{package}/main.buri"), &main);
    }
    scratch
}

/// **A unit an earlier build stored, damaged since, is compiled again.** The
/// unlike programs give a shared unit different keys, so each finds the
/// other's object only from the earlier build. Every object in the cache is
/// overwritten with zeros, its length kept, and a comment makes both
/// programs build again: each runs right and is the binary it would be alone.
#[test]
fn a_damaged_object_an_unlike_program_stored_is_compiled_again() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = unlike_programs("codegen-sharing-damaged");
    counted_build(&scratch, &["//..."]);
    let objects = object_entries(&scratch);
    assert!(!objects.is_empty(), "the cache holds no object files");
    for (entry, bytes) in objects {
        std::fs::write(&entry, vec![0; bytes.len()]).unwrap();
    }
    for package in ["cmd/a", "cmd/b"] {
        let main = format!("{package}/main.buri");
        let source = std::fs::read_to_string(scratch.path(&main)).unwrap();
        scratch.write(&main, &format!("// edited\n{source}"));
    }
    counted_build(&scratch, &["//..."]);
    assert_eq!(printed(&scratch, "cmd/a"), "33\n");
    assert_eq!(printed(&scratch, "cmd/b"), "21\n");
    let built = [
        ("cmd/a", executable(&scratch, "cmd/a")),
        ("cmd/b", executable(&scratch, "cmd/b")),
    ];
    for (package, built) in built {
        scratch.run(&["clean"]).ok();
        counted_build(&scratch, &[&format!("//{package}")]);
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
}

/// Each object file in the scratch's cache, with its bytes.
fn object_entries(scratch: &Scratch) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut objects = Vec::new();
    for dir in std::fs::read_dir(scratch.path(".buri/cache"))
        .unwrap()
        .flatten()
    {
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        for entry in entries.flatten().map(|e| e.path()).filter(|p| p.is_file()) {
            let bytes = std::fs::read(&entry).unwrap();
            let at = |range: std::ops::Range<usize>| bytes.get(range).unwrap_or_default();
            let object = (at(0..4) == [0xcf, 0xfa, 0xed, 0xfe] && at(12..16) == [1, 0, 0, 0])
                || (at(0..4) == *b"\x7fELF" && at(16..18) == [1, 0]);
            if object {
                objects.push((entry, bytes));
            }
        }
    }
    objects
}

/// **Objects an interrupted build left half written are compiled again.**
/// After a build of `//cmd/a`, each object in the cache is left as a build
/// stopped partway leaves one: alternately cut to half its length, or a new
/// empty file in its place. A comment makes `//cmd/a` build again: it compiles
/// those objects again, runs right, and is the binary a clean build makes.
#[test]
fn objects_an_interrupted_build_left_are_compiled_again() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-interrupted");
    counted_build(&scratch, &["//cmd/a"]);
    let objects = object_entries(&scratch);
    assert!(objects.len() > 1, "the cache holds too few object files");
    for (i, (entry, bytes)) in objects.iter().enumerate() {
        if i % 2 == 0 {
            let file = std::fs::OpenOptions::new().write(true).open(entry).unwrap();
            file.set_len(bytes.len() as u64 / 2).unwrap();
        } else {
            std::fs::remove_file(entry).unwrap();
            std::fs::write(entry, b"").unwrap();
        }
    }
    let main = "cmd/a/main.buri";
    let source = std::fs::read_to_string(scratch.path(main)).unwrap();
    scratch.write(main, &format!("// edited\n{source}"));
    let again = counted_build(&scratch, &["//cmd/a"]);
    assert!(
        again.get("objects compiled").copied().unwrap_or(0) >= objects.len() as u64,
        "{again:?}"
    );
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    let built = executable(&scratch, "cmd/a");
    scratch.run(&["clean"]).ok();
    counted_build(&scratch, &["//cmd/a"]);
    assert!(
        executable(&scratch, "cmd/a") == built,
        "//cmd/a differs from a clean build"
    );
}

/// **A build stores each object it compiles without renaming it into place.**
/// A cold build of `//...` stores its objects among its cache entries, and
/// the entries it renamed into place are only the others.
#[test]
fn a_build_stores_each_object_without_renaming_it() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-in-place");
    let cold = counted_build(&scratch, &["//..."]);
    let count = |name: &str| {
        *cold
            .get(name)
            .unwrap_or_else(|| panic!("no `{name}` in {cold:?}"))
    };
    let compiled = count("objects compiled");
    assert!(compiled > 0, "{cold:?}");
    assert!(
        count("cache entries stored") >= count("cache entries renamed into place") + compiled,
        "{cold:?}"
    );
}

/// **A cache that refuses tags stores whole objects and reuses them.** An
/// access list on `.buri/cache` refuses extended attributes, as a filesystem
/// without them does: a cold build of `//cmd/a` renames each object into
/// place and runs right, and `//cmd/b` then restores the objects it shares.
#[test]
#[cfg_attr(
    not(target_os = "macos"),
    ignore = "not run here: needs macOS access lists to refuse extended attributes"
)]
fn a_cache_that_refuses_tags_stores_whole_objects_and_reuses_them() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-no-tags");
    let cache = scratch.path(".buri/cache");
    std::fs::create_dir_all(&cache).unwrap();
    let user = String::from_utf8(
        std::process::Command::new("/usr/bin/id")
            .arg("-un")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let denied = std::process::Command::new("/bin/chmod")
        .arg("+a")
        .arg(format!(
            "user:{} deny writeextattr,file_inherit,directory_inherit",
            user.trim()
        ))
        .arg(&cache)
        .status()
        .unwrap();
    assert!(denied.success(), "chmod +a failed");
    let cold = counted_build(&scratch, &["//cmd/a"]);
    let compiled = cold.get("objects compiled").copied().unwrap_or(0);
    assert!(compiled > 0, "{cold:?}");
    assert!(
        cold.get("cache entries renamed into place")
            .copied()
            .unwrap_or(0)
            >= compiled,
        "{cold:?}"
    );
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    let shared = counted_build(&scratch, &["//cmd/b"]);
    assert!(
        shared.get("objects restored").copied().unwrap_or(0) > 0,
        "{shared:?}"
    );
}

/// A native program over `//lib/rows` that prints `body`, an `Int`, over the
/// rows `first` and `second`.
fn rows_program(body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/rows\" import {{ Row, width }};\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let first = Row {{ names: [\"a\", \"b\"], groups: [[\"c\"], [\"d\", \"e\"]] }};\n    \
         let second = Row {{ names: [\"f\"], groups: [[\"g\"]] }};\n    \
         let _ =io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// **Programs built together that drop the same records run right, and each
/// is the binary it would be built alone.** Every unit that drops a record of
/// lists defines that record's glue. A build emits each glue body once and
/// lays it out again in every unit that needs it, so which program reached a
/// body first decides nothing about the bytes.
#[test]
fn programs_built_together_that_drop_the_same_records_are_built_alike() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = Scratch::repo("codegen-sharing-rows");
    let binary = format!(
        "binary {{\n  dependencies: [\"//lib/rows\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
        host_variant()
    );
    scratch.write(
        "lib/rows/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/rows/lib.buri",
        "export struct Row {\n    export names: [Str],\n    export groups: [[Str]],\n}\n\n\
         export fn width(row: Row): Int {\n    \
         row.names.length() * 10 + row.groups.length()\n}\n",
    );
    for (package, body) in [
        ("cmd/a", "first.names.length() + second.groups.length()"),
        ("cmd/b", "width(first) + width(second)"),
    ] {
        scratch.write(&format!("{package}/BUILD.buri"), &binary);
        scratch.write(&format!("{package}/main.buri"), &rows_program(body));
    }

    scratch.run(&["build", "//..."]).ok();
    let mut built = Vec::new();
    for (package, want) in [("cmd/a", "3\n"), ("cmd/b", "33\n")] {
        assert_eq!(printed(&scratch, package), want, "//{package}");
        built.push((package, executable(&scratch, package)));
    }
    for (package, built) in built {
        scratch.run(&["clean"]).ok();
        scratch.run(&["build", &format!("//{package}")]).ok();
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
}

/// A library whose `count` passes its parameters round a loop, and whose `mix`
/// loops too, so neither is copied into its callers.
const STEPS: &str = "export fn mix(x: Int): Int {\n    if (x > 50) {\n        x\n    } else {\n        mix(x * 3 + 1)\n    }\n}\n\n\
     export fn count(n: Int, acc: Int): Int {\n    if (n <= 0) {\n        acc\n    } else {\n        count(n - 1, acc + mix(n) - n)\n    }\n}\n";

/// `STEPS` with a `count` that reads its parameters where they arrive and
/// passes neither on.
const STEPS_STRAIGHT: &str = "export fn mix(x: Int): Int {\n    if (x > 50) {\n        x\n    } else {\n        mix(x * 3 + 1)\n    }\n}\n\n\
     export fn count(n: Int, acc: Int): Int {\n    if (n < 0) {\n        1 + count(0, acc)\n    } else {\n        acc + n\n    }\n}\n";

/// A library whose `depth` walks a chain of links, passing each link's rest
/// round its loop.
const CHAIN: &str = "export enum Chain {\n    Link(Str, Chain),\n    End,\n}\n\n\
     export fn depth(c: Chain, n: Int): Int {\n    match (c) {\n        \
     .Link(s, rest) => if (n <= 0) { s.length() } else { depth(rest, n - 1) },\n        \
     .End => 0,\n    }\n}\n";

/// `CHAIN` with a `depth` that reads the chain where it arrives and passes
/// nothing on.
const CHAIN_STRAIGHT: &str = "export enum Chain {\n    Link(Str, Chain),\n    End,\n}\n\n\
     export fn depth(c: Chain, n: Int): Int {\n    match (c) {\n        \
     .Link(s, rest) => if (n < 0) { 1 + depth(rest, 0) } else { s.length() + n },\n        \
     .End => 0,\n    }\n}\n";

/// A native program over `//lib/steps` that prints `body`. Its `after` hands
/// `count` a value it reads again once `count` is done.
fn steps_program(k: i64, body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/steps\" import {{ mix, count }};\n\n\
         fn after(seed: Int): Int {{\n    let a = mix(seed);\n    \
         let b = count(a, {k});\n    a * 1000 + b\n}}\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// A native program over `//lib/chain` that prints `body`. Its `after` builds
/// a chain of two links, hands it to `depth`, and drops it once `depth` is
/// done.
fn chain_program(body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"core/str\" import * as str;\n\
         from \"//lib/chain\" import {{ Chain, depth }};\n\n\
         fn after<C: Allocator>(ctx: C, k: Int, n: Int): Str {{\n    \
         let t = str.format(ctx, \"<${{k}} is the string this test hands over>\");\n    \
         let inner = str.format(ctx, \"[${{k}} is the inner string of this chain]\");\n    \
         let r = depth(Chain.Link(t, Chain.Link(inner, Chain.End)), n);\n    \
         str.format(ctx, \"${{r}} ${{t}};\")\n}}\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// A scratch repository with the library `lib` at `//lib/{name}` and a native
/// binary over it at each of `programs`' packages.
fn library_repo(scratch_name: &str, name: &str, lib: &str, programs: &[(&str, String)]) -> Scratch {
    let scratch = Scratch::repo(scratch_name);
    let binary = format!(
        "binary {{\n  dependencies: [\"//lib/{name}\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
        host_variant()
    );
    scratch.write(
        &format!("lib/{name}/BUILD.buri"),
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(&format!("lib/{name}/lib.buri"), lib);
    for (package, source) in programs {
        scratch.write(&format!("{package}/BUILD.buri"), &binary);
        scratch.write(&format!("{package}/main.buri"), source);
    }
    scratch
}

/// What the program at `package` prints and how it exits, run with the
/// runtime's heap check on.
fn checked_run(scratch: &Scratch, package: &str) -> (String, Option<i32>, String) {
    let name = package.rsplit('/').next().unwrap();
    let binary = scratch.path(&format!(
        ".buri/out/native/{}/{package}/{name}",
        host_variant()
    ));
    let ran = std::process::Command::new(&binary)
        .env("BURI_RT_HEAP_CHECK", "1")
        .output()
        .unwrap_or_else(|e| panic!("{}: {e}", binary.display()));
    (
        String::from_utf8_lossy(&ran.stdout).into_owned(),
        ran.status.code(),
        String::from_utf8_lossy(&ran.stderr).into_owned(),
    )
}

/// **A value a program reads after handing it to a shared function keeps its
/// value, when the function loops on what it was handed.** `count` passes its
/// parameter round its loop. `//cmd/b` restores `//lib/steps` from `//cmd/a`'s
/// build, and still reads `a` as it was before the call.
#[test]
fn a_value_handed_to_a_shared_function_that_loops_on_it_keeps_its_value() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = library_repo(
        "codegen-sharing-steps",
        "steps",
        STEPS,
        &[
            ("cmd/a", steps_program(0, "after(2) + after(3)")),
            ("cmd/b", steps_program(1, "after(5) - after(1)")),
        ],
    );
    let together = counted_build(&scratch, &["//..."]);
    let skipped = together.get("units restored before lowering").copied();
    assert!(skipped.unwrap_or(0) > 0, "{together:?}");
    assert_eq!(printed(&scratch, "cmd/a"), "168720\n", "//cmd/a");
    assert_eq!(printed(&scratch, "cmd/b"), "27000\n", "//cmd/b");
}

/// **A value handed to a shared function that loops on it is dropped once,
/// whole.** `depth` passes each link's rest round its loop. `//cmd/b` restores
/// `//lib/chain` from `//cmd/a`'s build, and still frees the chain it built
/// and nothing else: the heap check finds every block freed.
#[test]
fn a_value_handed_to_a_shared_function_that_loops_on_it_is_dropped_whole() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = library_repo(
        "codegen-sharing-chain",
        "chain",
        CHAIN,
        &[
            (
                "cmd/a",
                chain_program("after(ctx, 12, 0)}${after(ctx, 5, 3)"),
            ),
            (
                "cmd/b",
                chain_program("after(ctx, 34, 1)}${after(ctx, 7, 2)"),
            ),
        ],
    );
    let together = counted_build(&scratch, &["//..."]);
    let skipped = together.get("units restored before lowering").copied();
    assert!(skipped.unwrap_or(0) > 0, "{together:?}");
    for (package, want) in [
        (
            "cmd/a",
            "39 <12 is the string this test hands over>;0 <5 is the string this test hands over>;\n",
        ),
        (
            "cmd/b",
            "38 <34 is the string this test hands over>;0 <7 is the string this test hands over>;\n",
        ),
    ] {
        let (out, code, err) = checked_run(&scratch, package);
        assert_eq!(out, want, "//{package}");
        assert_eq!(code, Some(0), "//{package}: {err}");
    }
}

/// **Editing a library function to loop on what it is handed rebuilds the
/// program that reads that value after the call right.** `//cmd/b` is built
/// over a `count` that passes nothing on, and again after `count` is edited to
/// pass its parameter round a loop, with `//cmd/b` itself unchanged.
#[test]
fn a_caller_is_built_right_after_its_callee_starts_looping_on_what_it_is_handed() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = library_repo(
        "codegen-sharing-steps-edit",
        "steps",
        STEPS_STRAIGHT,
        &[("cmd/b", steps_program(1, "after(5) - after(1)"))],
    );
    scratch.run(&["build", "//cmd/b"]).ok();
    assert_eq!(printed(&scratch, "cmd/b"), "27027\n");
    scratch.write("lib/steps/lib.buri", STEPS);
    scratch.run(&["build", "//cmd/b"]).ok();
    assert_eq!(printed(&scratch, "cmd/b"), "27000\n");
}

/// **Editing a library function to loop on what it is handed rebuilds the
/// program that drops that value after the call right.** `//cmd/b` is built
/// over a `depth` that passes nothing on, and again after `depth` is edited to
/// pass each link's rest round a loop, with `//cmd/b` itself unchanged. The
/// heap check finds every block freed.
#[test]
fn a_caller_drops_what_it_handed_right_after_its_callee_starts_looping_on_it() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = library_repo(
        "codegen-sharing-chain-edit",
        "chain",
        CHAIN_STRAIGHT,
        &[(
            "cmd/b",
            chain_program("after(ctx, 34, 1)}${after(ctx, 7, 2)"),
        )],
    );
    scratch.run(&["build", "//cmd/b"]).ok();
    scratch.write("lib/chain/lib.buri", CHAIN);
    scratch.run(&["build", "//cmd/b"]).ok();
    let (out, code, err) = checked_run(&scratch, "cmd/b");
    assert_eq!(
        out,
        "38 <34 is the string this test hands over>;0 <7 is the string this test hands over>;\n"
    );
    assert_eq!(code, Some(0), "{err}");
}

/// `heavy` is called once, from `wrap`, a one-line wrapper that `one` calls
/// and `two` names as a value. A program that calls `heavy` itself makes it
/// shared.
const WRAPPED: &str = "export fn heavy(x: Int): Int {\n    let a = x * 3 + 1;\n    \
     let b = a * a - x;\n    (a + b) % 1009\n}\n\n\
     export fn wrap(x: Int): Int {\n    heavy(x)\n}\n\n\
     fn apply(f: fn(Int) => Int, x: Int): Int {\n    f(x)\n}\n\n\
     export fn one(x: Int): Int {\n    wrap(x) + x * 7 - 1\n}\n\n\
     export fn two(x: Int): Int {\n    apply(wrap, x) * 2 + 1\n}\n";

/// A native program over `//lib/wrapped` that prints `body`, an `Int`.
fn wrapped_program(body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/wrapped\" import {{ heavy, wrap, one, two }};\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// **A function called once is inlined at that call alone, however often a
/// program copies the call.** `heavy` is called once in both programs, so
/// `wrap` takes its body, even where `//cmd/b`'s `main` copies `wrap`'s call
/// to `heavy` by inlining it. Both build
/// `//lib/wrapped` alike, so `//cmd/b` compiles its own `main` and restores
/// the rest, and both print the right answer.
#[test]
fn a_function_called_once_is_inlined_alike_however_often_its_caller_is_copied() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = library_repo(
        "codegen-sharing-single-use",
        "wrapped",
        WRAPPED,
        &[
            (
                "cmd/a",
                wrapped_program("one(5) + one(2) + two(3) + two(1)"),
            ),
            (
                "cmd/b",
                wrapped_program("one(5) + one(2) + two(3) + two(1) + wrap(4)"),
            ),
        ],
    );
    let (a_compiled, a_restored) = build(&scratch, "//cmd/a", false);
    assert!(a_compiled > 1, "//cmd/a compiled {a_compiled} objects");
    assert_eq!(a_restored, 0);
    let (b_compiled, b_restored) = build(&scratch, "//cmd/b", false);
    assert_eq!(
        (b_compiled, b_restored),
        (1, a_compiled - 1),
        "//cmd/b compiled its own main and restored the rest"
    );
    assert_eq!(printed(&scratch, "cmd/a"), "622\n");
    assert_eq!(printed(&scratch, "cmd/b"), "800\n");
}

/// **Programs that disagree on whether a function is called once each build
/// the same executable alone and together.** `//cmd/c` calls `heavy` itself,
/// so only `//cmd/a` and `//cmd/b` inline it into `wrap`. Every program prints
/// the right answer, built together or alone, and its executable is byte for
/// byte the same both ways.
#[test]
fn programs_that_disagree_on_a_function_called_once_build_alike_alone_and_together() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = library_repo(
        "codegen-sharing-single-use-mixed",
        "wrapped",
        WRAPPED,
        &[
            (
                "cmd/a",
                wrapped_program("one(5) + one(2) + two(3) + two(1)"),
            ),
            (
                "cmd/b",
                wrapped_program("one(5) + one(2) + two(3) + two(1) + wrap(4)"),
            ),
            (
                "cmd/c",
                wrapped_program("heavy(9) + one(5) + one(2) + two(3) + two(1)"),
            ),
        ],
    );
    counted_build(&scratch, &["//..."]);
    let mut built = Vec::new();
    for (package, want) in [("cmd/a", "622\n"), ("cmd/b", "800\n"), ("cmd/c", "1425\n")] {
        assert_eq!(printed(&scratch, package), want, "//{package}");
        built.push((package, want, executable(&scratch, package)));
    }
    for (package, want, built) in built {
        scratch.run(&["clean"]).ok();
        counted_build(&scratch, &[&format!("//{package}")]);
        assert_eq!(printed(&scratch, package), want, "//{package} alone");
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
}

/// A library whose functions go through every pass after the middle end's
/// shared half: a closure, a chain of list combinators that fuse, and a loop.
const TALLIES: &str = "from \"platform/effect\" import { Allocator };\n\
     from \"core/list\" import * as list;\n\n\
     export fn total<C: Allocator>(ctx: C, k: Int, n: Int): Int {\n    \
     list.range(ctx, 0, n).map(ctx, fn(x) => x * k).filter(ctx, fn(x) => x % 3 != 0).fold(fn(a, y) => a + y, 0)\n}\n\n\
     export fn summed(n: Int, acc: Int): Int {\n    \
     if (n == 0) { acc } else { summed(n - 1, acc + n) }\n}\n";

/// A native program over `//lib/tallies` whose `main` prints `body`, an `Int`.
fn tallies_program(body: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/tallies\" import {{ total, summed }};\n\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{{body}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// `//cmd/a` and `//cmd/b` over `//lib/tallies`, each calling both of its
/// functions twice.
fn tallies_repo(name: &str) -> Scratch {
    library_repo(
        name,
        "tallies",
        TALLIES,
        &[
            (
                "cmd/a",
                tallies_program(
                    "total(ctx, 2, 10) + total(ctx, 1, 4) + summed(5, 0) + summed(2, 0)",
                ),
            ),
            (
                "cmd/b",
                tallies_program(
                    "total(ctx, 4, 7) + total(ctx, 1, 5) + summed(4, 1) + summed(1, 0)",
                ),
            ),
        ],
    )
}

/// **Programs built together make each function they share once.** `//cmd/b`
/// reuses what `//cmd/a` made of `//lib/tallies` and the standard library, and
/// skips the native middle end for those functions, so the build walks fewer
/// bodies than the two programs built alone. Each executable prints the right
/// answer, and is byte for byte the one a build of that program alone makes.
#[test]
fn programs_built_together_make_each_function_they_share_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = tallies_repo("codegen-sharing-made-once");
    let walked = "bodies walked for calls and effects";
    let reused = "functions reused from another program";
    let together = counted_build(&scratch, &["//..."]);
    assert!(
        together.get(reused).copied().unwrap_or(0) > 0,
        "{together:?}"
    );
    let mut built = Vec::new();
    for (package, want) in [("cmd/a", "75\n"), ("cmd/b", "67\n")] {
        assert_eq!(printed(&scratch, package), want, "//{package}");
        built.push((package, want, executable(&scratch, package)));
    }
    let mut alone_walked = 0;
    for (package, want, built) in built {
        scratch.run(&["clean"]).ok();
        let alone = counted_build(&scratch, &[&format!("//{package}")]);
        assert_eq!(alone.get(reused), Some(&0), "//{package} alone");
        alone_walked += alone[walked];
        assert_eq!(printed(&scratch, package), want, "//{package} alone");
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
    assert!(
        together[walked] < alone_walked,
        "{} bodies walked together, {alone_walked} alone",
        together[walked]
    );
}

/// `//lib/tallies` with a third function, `doubled`, so a program can reach a
/// different part of it.
fn tallies_plus() -> String {
    format!(
        "{TALLIES}\nexport fn doubled(n: Int): Int {{\n    if (n <= 0) {{ 0 }} else {{ 2 + doubled(n - 1) }}\n}}\n"
    )
}

/// A native program over the three-function `//lib/tallies` whose `main`
/// imports `names` and prints `body`, an `Int`.
fn tallies_plus_program(names: &str, body: &str) -> String {
    tallies_program(body).replace("{ total, summed }", &format!("{{ {names} }}"))
}

/// `//cmd/a`, `//cmd/b` and, where `third` says, `//cmd/c`, over the
/// three-function `//lib/tallies`, each reaching a different part of it, with
/// what each prints.
fn tallies_parts_repo(name: &str, third: bool) -> (Scratch, Vec<(&'static str, &'static str)>) {
    let mut programs = vec![
        (
            "cmd/a",
            "72\n",
            tallies_plus_program(
                "total, summed",
                "total(ctx, 2, 10) + total(ctx, 1, 4) + summed(5, 0)",
            ),
        ),
        (
            "cmd/b",
            "61\n",
            tallies_plus_program(
                "total, doubled",
                "total(ctx, 4, 7) + total(ctx, 1, 5) + doubled(3)",
            ),
        ),
    ];
    if third {
        programs.push((
            "cmd/c",
            "63\n",
            tallies_plus_program(
                "total, summed, doubled",
                "total(ctx, 4, 6) + total(ctx, 1, 2) + summed(4, 0) + doubled(2)",
            ),
        ));
    }
    let sources: Vec<(&str, String)> = programs.iter().map(|(p, _, s)| (*p, s.clone())).collect();
    let scratch = library_repo(name, "tallies", &tallies_plus(), &sources);
    (
        scratch,
        programs.iter().map(|(p, want, _)| (*p, *want)).collect(),
    )
}

/// **Programs that reach different parts of a library take what two of them
/// made before.** `//cmd/a` calls `total` and `summed`, `//cmd/b` calls
/// `total` and `doubled`, and `//cmd/c` calls all three, so none can take
/// another's whole library unit. `//cmd/b` makes `total` a second time and
/// keeps it, and `//cmd/c` takes it, with its closures and its fused chain,
/// so the build lowers fewer bodies than the three programs built alone. A
/// program built alone keeps nothing. Each executable prints the right
/// answer, and is byte for byte the one a build of that program alone makes.
#[test]
fn programs_reaching_different_parts_of_a_library_take_what_two_made_before() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let (scratch, programs) = tallies_parts_repo("codegen-sharing-functions-restored", true);
    let lowered = "function bodies lowered";
    let restored = "functions restored from another program";
    let kept = "functions kept for other programs";
    let together = counted_build(&scratch, &["//..."]);
    assert!(
        together.get(restored).copied().unwrap_or(0) > 0,
        "{together:?}"
    );
    assert!(together.get(kept).copied().unwrap_or(0) > 0, "{together:?}");
    let mut built = Vec::new();
    for (package, want) in programs {
        assert_eq!(printed(&scratch, package), want, "//{package}");
        built.push((package, want, executable(&scratch, package)));
    }
    let mut alone_lowered = 0;
    for (package, want, built) in built {
        scratch.run(&["clean"]).ok();
        let alone = counted_build(&scratch, &[&format!("//{package}")]);
        assert_eq!(alone.get(restored), Some(&0), "//{package} alone");
        assert_eq!(alone.get(kept), Some(&0), "//{package} alone");
        alone_lowered += alone[lowered];
        assert_eq!(printed(&scratch, package), want, "//{package} alone");
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
    assert!(
        together[lowered] < alone_lowered,
        "{} bodies lowered together, {alone_lowered} alone",
        together[lowered]
    );
}

/// **A function the second program makes first is taken by the third.**
/// `//cmd/a` calls `total` and `summed`, `//cmd/b` calls `total` and
/// `doubled`, and `//cmd/c` calls `summed` and `doubled`. `//cmd/b` can't take
/// the library's unit `//cmd/a` made, so it keeps what it makes of it, though
/// it is the first to make `doubled`, and `//cmd/c` takes `doubled` rather than
/// make it again. Each executable prints the right answer, and is byte for
/// byte the one a build of that program alone makes.
#[test]
fn a_function_the_second_program_makes_first_is_taken_by_the_third() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let programs = [
        (
            "cmd/a",
            "69\n",
            tallies_plus_program("total, summed", "total(ctx, 2, 10) + summed(5, 0)"),
        ),
        (
            "cmd/b",
            "54\n",
            tallies_plus_program("total, doubled", "total(ctx, 4, 7) + doubled(3)"),
        ),
        (
            "cmd/c",
            "14\n",
            tallies_plus_program("summed, doubled", "summed(4, 0) + doubled(2)"),
        ),
    ];
    let sources: Vec<(&str, String)> = programs.iter().map(|(p, _, s)| (*p, s.clone())).collect();
    let scratch = library_repo(
        "codegen-sharing-taken-from-the-second",
        "tallies",
        &tallies_plus(),
        &sources,
    );
    let restored = "functions restored from another program";
    let together = counted_build(&scratch, &["//..."]);
    assert!(
        together.get(restored).copied().unwrap_or(0) > 0,
        "{together:?}"
    );
    let mut built = Vec::new();
    for (package, want, _) in &programs {
        assert_eq!(printed(&scratch, package), *want, "//{package}");
        built.push((package, want, executable(&scratch, package)));
    }
    for (package, want, built) in built {
        scratch.run(&["clean"]).ok();
        let alone = counted_build(&scratch, &[&format!("//{package}")]);
        assert_eq!(alone.get(restored), Some(&0), "//{package} alone");
        assert_eq!(printed(&scratch, package), *want, "//{package} alone");
        assert!(
            executable(&scratch, package) == built,
            "//{package} differs built alone"
        );
    }
}

/// **A function only two programs make is made by both.** `//cmd/b` keeps
/// what it makes of the library, for a third program, and takes nothing,
/// since `//cmd/a` kept nothing. Each executable prints the right
/// answer.
#[test]
fn a_function_two_programs_make_is_kept_by_the_second_and_taken_by_neither() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let (scratch, programs) = tallies_parts_repo("codegen-sharing-functions-kept", false);
    let together = counted_build(&scratch, &["//..."]);
    assert_eq!(
        together.get("functions restored from another program"),
        Some(&0),
        "{together:?}"
    );
    assert!(
        together
            .get("functions kept for other programs")
            .copied()
            .unwrap_or(0)
            > 0,
        "{together:?}"
    );
    for (package, want) in programs {
        assert_eq!(printed(&scratch, package), want, "//{package}");
    }
}

/// **A function taken from the memo comes out right behind a unit taken
/// whole that mints functions.** Each program first calls `//lib/first`'s
/// `first`, whose chain fuses and whose lambdas lift, and whose unit `//cmd/b`
/// and `//cmd/c` take whole. `//cmd/c` then takes `total`, with what it
/// minted, as in the three-program test above. Each executable prints the
/// right answer.
#[test]
fn a_function_taken_behind_a_unit_taken_whole_that_mints_comes_out_right() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let (scratch, programs) = tallies_parts_repo("codegen-sharing-behind-a-unit", true);
    scratch.write(
        "lib/first/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/first/lib.buri",
        "from \"platform/effect\" import { Allocator };\n\n\
         export fn first<C: Allocator>(ctx: C, xs: [Int]): Int {\n    \
         let kept = xs.filter(ctx, fn(a) => a > 0);\n    \
         kept.fold(fn(s, a) => s + a, 0) + kept.length()\n}\n",
    );
    for (package, _) in &programs {
        let build = scratch.read(&format!("{package}/BUILD.buri"));
        scratch.write(
            &format!("{package}/BUILD.buri"),
            &build.replace(
                "[\"//lib/tallies\"]",
                "[\"//lib/first\", \"//lib/tallies\"]",
            ),
        );
        let main = scratch.read(&format!("{package}/main.buri"));
        let main = main
            .replace(
                "from \"//lib/tallies\"",
                "from \"//lib/first\" import { first };\nfrom \"//lib/tallies\"",
            )
            .replace("\"${", "\"${first(ctx, [1, 2, -3]) + first(ctx, [4]) + ");
        scratch.write(&format!("{package}/main.buri"), &main);
    }
    let together = counted_build(&scratch, &["//..."]);
    assert!(
        together
            .get("functions restored from another program")
            .copied()
            .unwrap_or(0)
            > 0,
        "{together:?}"
    );
    assert!(
        together
            .get("units restored before lowering")
            .copied()
            .unwrap_or(0)
            > 0,
        "{together:?}"
    );
    for (package, want) in programs {
        let want = format!("{}\n", want.trim().parse::<i64>().unwrap() + 10);
        assert_eq!(printed(&scratch, package), want, "//{package}");
    }
}

/// A library with a counted chain, whose predicate lifts and whose
/// `filter(..).length()` fuses into a count, a plain recursive function, and
/// two more that tell programs' units apart.
const COUNTS: &str = "from \"platform/effect\" import { Allocator };\n\
     from \"core/list\" import * as list;\n\n\
     export fn evens<C: Allocator>(ctx: C, n: Int): Int {\n    \
     list.range(ctx, 0, n).filter(ctx, fn(x) => x % 2 == 0).length()\n}\n\n\
     export fn steps(n: Int): Int {\n    if (n <= 0) { 0 } else { 3 + steps(n - 1) }\n}\n\n\
     export fn doubling(n: Int): Int {\n    if (n <= 0) { 1 } else { 2 * doubling(n - 1) }\n}\n\n\
     export fn sevens(n: Int): Int {\n    if (n <= 0) { 5 } else { 7 + sevens(n - 1) }\n}\n";

/// **A third program takes a fused count and a function that mints nothing
/// from the memo.** `//cmd/a`, `//cmd/b` and `//cmd/c` each call `evens` and
/// `steps` with a different rest of `//lib/counts`, so none can take another's
/// unit whole. `//cmd/c` takes both functions, `evens` with its count and its
/// predicate. Each executable prints the right answer.
#[test]
fn a_third_program_takes_a_fused_count_and_a_function_that_mints_nothing() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let programs = [
        (
            "cmd/a",
            "evens, steps, doubling",
            "evens(ctx, 10) + evens(ctx, 3) + steps(4) + doubling(3)",
            "27\n",
        ),
        (
            "cmd/b",
            "evens, steps, sevens",
            "evens(ctx, 7) + evens(ctx, 1) + steps(2) + sevens(1)",
            "23\n",
        ),
        (
            "cmd/c",
            "evens, steps",
            "evens(ctx, 5) + evens(ctx, 2) + steps(5)",
            "19\n",
        ),
    ];
    let sources: Vec<(&str, String)> = programs
        .iter()
        .map(|(package, names, body, _)| {
            let source = tallies_program(body)
                .replace("{ total, summed }", &format!("{{ {names} }}"))
                .replace("//lib/tallies", "//lib/counts");
            (*package, source)
        })
        .collect();
    let scratch = library_repo("codegen-sharing-fused-count", "counts", COUNTS, &sources);
    let together = counted_build(&scratch, &["//..."]);
    assert!(
        together
            .get("functions restored from another program")
            .copied()
            .unwrap_or(0)
            >= 2,
        "{together:?}"
    );
    for (package, _, _, want) in programs {
        assert_eq!(printed(&scratch, package), want, "//{package}");
    }
}

/// A library over a record of two numbers, which holds no count.
const PAIRS: &str = "from \"platform/effect\" import { Allocator };\n\n\
     export struct Pair {\n    export a: Int,\n    export b: Int,\n}\n\n\
     export fn total(ps: [Pair], k: Int): Int {\n    \
     ps.fold(fn(acc: Int, p: Pair) => acc + p.a * k + p.b, 0)\n}\n\n\
     export fn pick(p: Pair, q: Pair, k: Int): Int {\n    \
     if (k > 3) {\n        p.a + k\n    } else {\n        q.b - k\n    }\n}\n\n\
     export fn keep<C: Allocator>(ctx: C, ps: [Pair], k: Int): [Pair] {\n    \
     ps.filter(ctx, fn(p: Pair) => p.a > k)\n}\n";

/// A native program over `//lib/pairs`. With `tree`, `main` first builds a
/// recursive type that holds a `Pair`, and walks it.
fn pairs_program(tree: bool) -> String {
    let (items, n) = if tree {
        (
            "enum Tree {\n    Node(Tree, Pair),\n    Leaf,\n}\n\n\
             fn size(t: Tree): Int {\n    match (t) {\n        \
             .Node(rest, p) => p.a + size(rest),\n        .Leaf => 0,\n    }\n}\n\n",
            "size(Tree.Node(Tree.Node(Tree.Leaf, Pair { a: 5, b: 6 }), Pair { a: 7, b: 8 }))",
        )
    } else {
        ("", "7")
    };
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/pairs\" import {{ Pair, total, pick, keep }};\n\n{items}\
         export fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let n = {n};\n    \
         let ps = [Pair {{ a: 1, b: 2 }}, Pair {{ a: n, b: 4 }}];\n    \
         let x = pick(Pair {{ a: 1, b: 2 }}, Pair {{ a: 3, b: 4 }}, n) + pick(Pair {{ a: 6, b: 2 }}, Pair {{ a: 3, b: 9 }}, 1);\n    \
         let _ = io.println(ctx, \"${{total(keep(ctx, ps, 2), 2) + total(ps, 5) + x}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// **A program builds the same executable alone and together, whichever
/// program first asks about a recursive type.** One program walks a tree that
/// holds a `Pair` and the other doesn't. Both share `//lib/pairs`. Each
/// executable is byte for byte the one a build of that program alone makes, and
/// runs right with the heap check on, whichever of the two builds first.
#[test]
fn programs_built_together_build_alike_whichever_asks_about_a_recursive_type_first() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    for (name, tree) in [
        ("codegen-sharing-pairs-a", "cmd/a"),
        ("codegen-sharing-pairs-b", "cmd/b"),
    ] {
        let programs: Vec<(&str, String)> = ["cmd/a", "cmd/b"]
            .into_iter()
            .map(|package| (package, pairs_program(package == tree)))
            .collect();
        let scratch = library_repo(name, "pairs", PAIRS, &programs);
        counted_build(&scratch, &["//..."]);
        let mut built = Vec::new();
        for (package, _) in &programs {
            let want = if *package == tree { "120\n" } else { "80\n" };
            assert_eq!(
                checked_run(&scratch, package),
                (want.to_string(), Some(0), String::new()),
                "//{package}"
            );
            built.push((*package, executable(&scratch, package)));
        }
        for (package, built) in built {
            scratch.run(&["clean"]).ok();
            counted_build(&scratch, &[&format!("//{package}")]);
            assert!(
                executable(&scratch, package) == built,
                "//{package} differs built alone, with the tree in //{tree}"
            );
        }
    }
}

/// The repository of `repositories/testing/a_shared_library_writes_with_each_suites_equal`:
/// `//lib/ops` writes a signal of a `Person`, and the suites of `//lib/a` and
/// `//lib/b` each derive `Equal` for a type of their own with `Person`'s shape,
/// so each program names the comparison `//lib/ops`'s write needs after a
/// different type.
fn equal_writes(name: &str) -> Scratch {
    Scratch::copy_of(
        name,
        &tests_dir()
            .join("repositories/testing/a_shared_library_writes_with_each_suites_equal/repo"),
    )
}

/// **Programs built in one process write with each one's own comparison.**
/// Each suite is a program of its own, so the second restores `//lib/ops`'s
/// unit from what the first lowered, and the unit must call the comparison
/// the second program defines rather than the first's.
#[test]
fn suites_built_together_write_with_each_ones_own_comparison() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = equal_writes("codegen-sharing-equal-writes");
    scratch
        .run_with_env(&["test", "//lib/..."], &[("BURI_TEST_BATCH_BYTES", "1")])
        .ok()
        .says("4 passed, 0 failed");
}

/// **A release suite writes with its own comparison after another suite's
/// build.** The optimizing backend keys `//lib/ops`'s object the same way, so
/// `//lib/b` must not restore the object `//lib/a` stored.
#[test]
fn a_release_suite_writes_with_its_own_comparison_after_another_suites_build() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = equal_writes("codegen-sharing-equal-writes-release");
    let first = scratch.run(&["test", "--release", "//lib/a"]);
    if first.stderr.contains("built without `backend-llvm`") {
        first.exits(1);
        return;
    }
    first.ok().says("2 passed, 0 failed");
    scratch
        .run(&["test", "--release", "//lib/b"])
        .ok()
        .says("2 passed, 0 failed");
}

/// `//lib/lists`, for [`equal_sorts`].
const SORTS_LIB: &str = r#"from "platform/effect" import { Allocator };
from "//lib/people" import { Person };

export fn byAge<C: Allocator>(ctx: C, people: [Person]): [Person] {
    let young = people.filter(ctx, fn(p) => p.1 < 18);
    let old = people.filter(ctx, fn(p) => p.1 >= 18);
    let first = young.sortBy(ctx, fn(a, b) => a.1.compare(b.1));
    let then = old.sortBy(ctx, fn(a, b) => b.1.compare(a.1));
    first.concat(ctx, then)
}
"#;

/// A suite of [`equal_sorts`], with its own type `Cat`.
const SORTS_SUITE: &str = r#"from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Ui };
from "platform/effect/testing" import { alloc, headless };
from "ui/signal" import { signal };
from "//lib/lists" import { byAge };
from "//lib/people" import { Person };

derive Equal for Cat;
struct Cat(Str, Int);

test "a local record compares by shape" {
    assert.isTrue(Cat("tom", 3) == Cat("tom", 3));
}

test "a sorted list starts with the youngest" {
    let ctx = context { Ui: headless(), Allocator: alloc() };
    let _ = signal(ctx, Person("ada", 36));
    let sorted = byAge(ctx, [Person("cy", 7), Person("bo", 2)]);
    assert.equal(sorted.map(ctx, fn(p) => p.0), ["bo", "cy"]);
}

test "a sorted list puts the eldest adult after the children" {
    let ctx = context { Ui: headless(), Allocator: alloc() };
    let _ = signal(ctx, Person("ada", 36));
    let sorted = byAge(ctx, [Person("al", 40), Person("cy", 7), Person("di", 50)]);
    assert.equal(sorted.map(ctx, fn(p) => p.0), ["cy", "di", "al"]);
}

test "an empty list sorts to an empty list" {
    let ctx = context { Ui: headless(), Allocator: alloc() };
    assert.equal(byAge(ctx, []).length(), 0);
}
"#;

/// `//lib/lists` sorts a list of `Person`s. A sort keeps the block it sorts,
/// so its object compares the elements with the program's comparison for a
/// `Person`. The suites of `//lib/a` and `//lib/b` each write a signal of a
/// `Person` and derive `Equal` for a type of their own with its shape, so each
/// program names that comparison after a different type.
fn equal_sorts(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    let public = "library {\n    visibility: [\"//visibility:public\"]\n}\n";
    scratch.write("lib/people/BUILD.buri", public);
    scratch.write(
        "lib/people/lib.buri",
        "derive Equal for Person;\nexport struct Person(export Str, export Int);\n",
    );
    scratch.write(
        "lib/lists/BUILD.buri",
        "library {\n    dependencies: [\"//lib/people\"]\n    \
         visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/lists/lib.buri", SORTS_LIB);
    for (suite, own) in [("a", "Cat"), ("b", "Animal")] {
        scratch.write(
            &format!("lib/{suite}/BUILD.buri"),
            "library {\n    sources: []\n    dependencies: [\"//lib/lists\", \"//lib/people\"]\n\n    \
             test {\n        sources: [\"test/sorts.buri\"]\n    }\n}\n",
        );
        scratch.write(&format!("lib/{suite}/lib.buri"), "");
        scratch.write(
            &format!("lib/{suite}/test/sorts.buri"),
            &SORTS_SUITE.replace("Cat", own),
        );
    }
    scratch
}

/// **Programs built in one process sort with each one's own comparison.**
/// Each suite is a program of its own, so the second restores `//lib/lists`'s
/// unit from what the first lowered, and the unit must name the comparison
/// the second program defines rather than the first's.
#[test]
fn suites_built_together_sort_with_each_ones_own_comparison() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = equal_sorts("codegen-sharing-equal-sorts");
    scratch
        .run_with_env(&["test", "//lib/..."], &[("BURI_TEST_BATCH_BYTES", "1")])
        .ok()
        .says("8 passed, 0 failed");
}

/// A library with one function for each kind of thing a unit's object reads
/// off its IR: an integer, float, string, char and bool constant, an operator,
/// a callee, a field, a variant, a match case and an abort's place.
const KINDS: &str = "export struct Pair {\n    a: Int,\n    b: Int,\n}\n\n\
     export enum Side {\n    Left(Int),\n    Right(Int),\n}\n\n\
     export fn count(): Int { 41 }\n\
     export fn scale(): Float { 1.5 }\n\
     export fn word(): Str { \"left\" }\n\
     export fn letter(): Char { 'a' }\n\
     export fn flag(): Bool { true }\n\
     export fn mixed(a: Int, b: Int): Int { a + b }\n\
     export fn one(): Int { 1 }\n\
     export fn two(): Int { 2 }\n\
     export fn picked(): Int { one() }\n\
     export fn pair(): Pair { Pair { a: 1, b: 2 } }\n\
     export fn side(p: Pair): Int { p.a }\n\
     export fn made(): Side { .Left(5) }\n\
     export fn named(n: Int): Str {\n    match (n) {\n        3 => \"three\",\n        _ => \"other\",\n    }\n}\n\
     export fn ratio(a: Int, b: Int): Int { a / b }\n";

/// A program printing every [`KINDS`] function, or dividing by zero in the
/// library when it's given an argument.
const KINDS_MAIN: &str = "from \"platform/effect\" import { Allocator, Environment, Stdout };\n\
     from \"core/env\" import * as env;\n\
     from \"native\" import { NativeHost };\n\
     from \"core/io\" import * as io;\n\
     from \"//lib/kinds\" import * as k;\n\n\
     export fn main(host: NativeHost): Result<(), Str> {\n    \
     let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env };\n    \
     let n = env.arguments(ctx).length();\n    \
     let side = match (k.made()) {\n        .Left(v) => v,\n        .Right(v) => 100 + v,\n    };\n    \
     let said = if (n == 0) {\n        \
     \"${k.count()} ${k.scale()} ${k.word()} ${k.letter()} ${k.flag()} ${k.mixed(3, 4)} \
     ${k.picked()} ${k.side(k.pair())} ${side} ${k.named(3)}\"\n    \
     } else {\n        \"${k.ratio(10, n - 1)}\"\n    };\n    \
     let _ = io.println(ctx, said).ignore();\n    \
     .Ok(())\n}\n";

/// What `//cmd/kinds` writes to stderr when it's given one argument.
fn aborted(scratch: &Scratch) -> String {
    let binary = scratch.path(&format!(
        ".buri/out/native/{}/cmd/kinds/kinds",
        host_variant()
    ));
    let ran = std::process::Command::new(&binary)
        .arg("x")
        .output()
        .unwrap_or_else(|e| panic!("{}: {e}", binary.display()));
    String::from_utf8_lossy(&ran.stderr).into_owned()
}

/// **Each kind of edit to a unit's code reaches its object.** One edit at a
/// time changes one constant, operator, callee, field, variant, match case or
/// abort place in `//lib/kinds`, and the rebuilt program prints the edited
/// answer rather than restoring the old object. Undoing the edit restores
/// every object, because the key is a function of the code alone.
#[test]
fn each_kind_of_edit_to_a_unit_reaches_its_object() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = Scratch::repo("codegen-sharing-kinds");
    scratch.write(
        "lib/kinds/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/kinds/lib.buri", KINDS);
    scratch.write(
        "cmd/kinds/BUILD.buri",
        &format!(
            "binary {{\n  dependencies: [\"//lib/kinds\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
            host_variant()
        ),
    );
    scratch.write("cmd/kinds/main.buri", KINDS_MAIN);
    let first = "41 1.5 left a true 7 1 1 5 three\n";
    let place =
        |line: usize| format!("abort: division by zero\n  at lib/kinds/lib.buri:{line}:40\n");
    build(&scratch, "//cmd/kinds", false);
    assert_eq!(printed(&scratch, "cmd/kinds"), first);
    assert_eq!(aborted(&scratch), place(29));

    let edits = [
        ("{ 41 }", "{ 42 }", "42 1.5 left a true 7 1 1 5 three\n"),
        ("1.5", "2.5", "41 2.5 left a true 7 1 1 5 three\n"),
        (
            "\"left\"",
            "\"right\"",
            "41 1.5 right a true 7 1 1 5 three\n",
        ),
        ("'a'", "'b'", "41 1.5 left b true 7 1 1 5 three\n"),
        (
            "{ true }",
            "{ false }",
            "41 1.5 left a false 7 1 1 5 three\n",
        ),
        ("a + b", "a * b", "41 1.5 left a true 12 1 1 5 three\n"),
        (
            "{ one() }",
            "{ two() }",
            "41 1.5 left a true 7 2 1 5 three\n",
        ),
        ("p.a", "p.b", "41 1.5 left a true 7 1 2 5 three\n"),
        (
            ".Left(5)",
            ".Right(5)",
            "41 1.5 left a true 7 1 1 105 three\n",
        ),
        ("3 =>", "4 =>", "41 1.5 left a true 7 1 1 5 other\n"),
    ];
    for (from, to, want) in edits {
        scratch.edit("lib/kinds/lib.buri", from, to);
        let (compiled, _) = build(&scratch, "//cmd/kinds", false);
        assert!(compiled > 0, "`{from}` to `{to}` compiled nothing");
        assert_eq!(printed(&scratch, "cmd/kinds"), want, "`{from}` to `{to}`");
        scratch.write("lib/kinds/lib.buri", KINDS);
        let (compiled, _) = build(&scratch, "//cmd/kinds", false);
        assert_eq!(compiled, 0, "undoing `{from}` to `{to}`");
        assert_eq!(
            printed(&scratch, "cmd/kinds"),
            first,
            "undoing `{from}` to `{to}`"
        );
    }

    // A line above the division moves only the place its abort names.
    scratch.write("lib/kinds/lib.buri", &format!("\n{KINDS}"));
    let (compiled, _) = build(&scratch, "//cmd/kinds", false);
    assert!(compiled > 0, "moving the abort compiled nothing");
    assert_eq!(aborted(&scratch), place(30));
}

/// `//lib/shapes`: a `Held` holding a list of `Inner`s, each holding a
/// `Mood`, and a function that makes one. Each edit swaps one piece of the
/// source for another.
const SHAPES: &str = "export enum Mood {\n    Calm,\n    Loud(Str),\n}\n\n\
     export struct Inner {\n    export mood: Mood,\n    export n: Int,\n}\n\n\
     export struct Held {\n    export first: Str,\n    export pad: Int,\n    \
     export more: Str,\n    export second: Int,\n    export items: [Inner],\n}\n\n\
     export fn made(): Held {\n    \
     Held { first: \"first\", pad: 0, more: \"more\", second: 2, \
     items: [Inner { mood: .Loud(\"loud\"), n: 3 }] }\n}\n";

/// `//lib/use`: reads `Held`'s fields, and is never edited.
const SHAPES_USE: &str = "from \"platform/effect\" import { Allocator };\n\
     from \"core/str\" import * as str;\n\
     from \"//lib/shapes\" import { Held };\n\n\
     export fn said<C: Allocator>(ctx: C, held: Held, k: Int): Str {\n    \
     str.format(ctx, \"${held.first} ${held.second} ${held.items.length()} ${k}\")\n}\n";

/// `//cmd/shapes`: holds a `Held` behind an actor, whose code is sized from
/// `Held`'s layout and the layouts it reaches, and prints what the actor
/// answers.
const SHAPES_MAIN: &str = "from \"core/actor\" import * as actor;\n\
     from \"core/actor\" import { Actor, Stepped };\n\
     from \"platform/effect\" import { Allocator, Stdout, Tasks };\n\
     from \"native\" import { NativeHost };\n\
     from \"core/io\" import * as io;\n\
     from \"//lib/shapes\" import { Held, made };\n\
     from \"//lib/use\" import { said };\n\n\
     fn holder<C: Allocator>(): Actor<C, Held, Int, Str> {\n    \
     Actor {\n        \
     state: made(),\n        \
     step: fn(c, held, k) => Stepped { state: held, answer: said(c, held, k) },\n        \
     onStop: .None,\n    \
     }\n}\n\n\
     export fn main(host: NativeHost): Result<(), Str> {\n    \
     let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };\n    \
     let held = actor.start(ctx, holder());\n    \
     let said = held.sendMessage(ctx, 1).withDefault(\"none\");\n    \
     let _ = io.println(ctx, said).ignore();\n    \
     let _ = held.stop(ctx).ignore();\n    \
     .Ok(())\n}\n";

/// **Each kind of edit to a type reaches the objects sized from it.** The
/// standard library's actor code holds `//lib/shapes`'s `Held`, and names it
/// alike whatever its fields are. One edit at a time changes a field's type,
/// the fields' order, a variant of a type reached across a list, or a field of
/// that type, and the rebuilt executable prints the same, runs clean, and is
/// byte for byte the one a clean build makes.
#[test]
fn each_kind_of_edit_to_a_type_reaches_the_objects_sized_from_it() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = Scratch::repo("codegen-sharing-shapes");
    scratch.write(
        "lib/shapes/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/shapes/lib.buri", SHAPES);
    scratch.write(
        "lib/use/BUILD.buri",
        "library {\n  dependencies: [\"//lib/shapes\"]\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/use/lib.buri", SHAPES_USE);
    scratch.write(
        "cmd/shapes/BUILD.buri",
        &format!(
            "binary {{\n  dependencies: [\"//lib/shapes\", \"//lib/use\"]\n  outputs: [{{ platform: \"native\", variant: \"{}\" }}]\n}}\n",
            host_variant()
        ),
    );
    scratch.write("cmd/shapes/main.buri", SHAPES_MAIN);
    let ran = |scratch: &Scratch, edit: &str| {
        let (out, code, err) = checked_run(scratch, "cmd/shapes");
        assert_eq!(
            (out.as_str(), code),
            ("first 2 1 1\n", Some(0)),
            "{edit}: {err}"
        );
    };
    build(&scratch, "//cmd/shapes", false);
    ran(&scratch, "before any edit");

    let edits: [(&str, &[(&str, &str)]); 4] = [
        (
            "a field's type",
            &[("pad: Int,", "pad: Str,"), ("pad: 0,", "pad: \"pad\",")],
        ),
        (
            "the fields' order",
            &[(
                "export pad: Int,\n    export more: Str,",
                "export more: Str,\n    export pad: Int,",
            )],
        ),
        (
            "a variant added",
            &[(
                "    Loud(Str),\n",
                "    Loud(Str),\n    Torn(Str, Str, Str),\n",
            )],
        ),
        (
            "a nested field's type",
            &[("n: Int,", "n: Str,"), ("n: 3 }", "n: \"three\" }")],
        ),
    ];
    for (edit, swaps) in edits {
        for (from, to) in swaps {
            scratch.edit("lib/shapes/lib.buri", from, to);
        }
        build(&scratch, "//cmd/shapes", false);
        ran(&scratch, edit);
        let rebuilt = executable(&scratch, "cmd/shapes");
        scratch.run(&["clean"]).ok();
        build(&scratch, "//cmd/shapes", false);
        assert!(
            executable(&scratch, "cmd/shapes") == rebuilt,
            "{edit}: the rebuilt executable differs from a clean build's"
        );
        scratch.write("lib/shapes/lib.buri", SHAPES);
        build(&scratch, "//cmd/shapes", false);
    }
}

/// **Programs built side by side lower each unit they share once, as one at a
/// time do.** While one program lowers what two share, the other waits for it
/// and restores it, so the build lowers as many function bodies under
/// `BURI_THREADS=2` as under `BURI_THREADS=1`, and both programs print the same.
#[test]
fn programs_built_side_by_side_lower_what_they_share_once() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::codegen_sharing", &why);
        return;
    }
    let scratch = repo("codegen-sharing-side-by-side");
    let lowered = |all: &str| -> u64 {
        all.lines()
            .find_map(|l| l.trim_start().strip_prefix("function bodies lowered "))
            .unwrap_or_else(|| panic!("no count in\n{all}"))
            .parse()
            .unwrap()
    };
    let one = scratch.run_with_env(
        &["build", "//..."],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    one.ok();
    scratch.run(&["clean"]).ok();

    let held = crate::held::Held::new("codegen-sharing-side-by-side");
    held.hold("units-claimed", 1);
    held.hold("units-waiting", 1);
    let mut build = held.start_with_env(
        &scratch,
        &["build", "//..."],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "2")],
    );
    let claimed = held.reached("units-claimed", 1);
    held.at("units-waiting", 1, || {});
    claimed.go();
    assert!(build.wait().unwrap().success(), "{}", held.printed());
    assert_eq!(lowered(&held.printed()), lowered(&one.all()));
    assert_eq!(printed(&scratch, "cmd/a"), "20\n");
    assert_eq!(printed(&scratch, "cmd/b"), "29\n");
}

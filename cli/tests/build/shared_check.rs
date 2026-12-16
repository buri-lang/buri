//! `buri build` checks each module once, for every program and every entry
//! that reaches it, and each artifact behaves as if built on its own.
use crate::harness::*;

/// A library with a styled helper, and two programs that use it: `//cmd/app`
/// is a page and a node program out of one `main.buri`, and `//cmd/other` is a
/// second page that styles the helper differently.
fn repository(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/look/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/look/lib.buri",
        "from \"ui/node\" import * as ui;\n\
         from \"ui/node\" import { Node };\n\
         from \"ui/style\" import { Style };\n\n\
         export fn card<C>(styles: [Style], children: [Node<C>]): Node<C> {\n    \
         ui.stack({ styles: [.Group(styles)], children: children })\n}\n\n\
         export fn word(): Str {\n    \"shared\"\n}\n",
    );
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/look\"]\n\n    outputs: [\n        \
         { platform: \"web\", entries: [{ name: \"main\", function: \"page\" }] },\n        \
         { platform: \"node\" },\n    \
         ]\n}\n",
    );
    scratch.write(
        "cmd/app/main.buri",
        "from \"core/io\" import * as io;\n\
         from \"platform/effect\" import { Allocator, Stdout, Ui, Watch };\n\
         from \"node\" import { NodeHost };\n\
         from \"ui/node\" import * as ui;\n\
         from \"web\" import { WebHost };\n\
         from \"//lib/look\" import { card, word };\n\n\
         export fn page(host: WebHost): Result<(), Str> {\n    \
         let ctx = context {\n        Allocator: host.alloc,\n        Stdout: host.stdout,\n        \
         Ui: host.ui,\n        Watch: host.watch,\n    };\n    \
         let _ = io.println(ctx, \"page\").mapErr(fn(_e) => \"could not write\")?;\n    \
         let _ = io.println(ctx, word()).mapErr(fn(_e) => \"could not write\")?;\n    \
         ui.mount(ctx, card([.MinWidth(.Px(285))], [ui.text({ content: .Const(\"app\") })]), [])\n}\n\n\
         export fn main(host: NodeHost): Result<(), Str> {\n    \
         let ctx = context {\n        Allocator: host.alloc,\n        Stdout: host.stdout,\n    };\n    \
         let _ = io.println(ctx, \"node\").mapErr(fn(_e) => \"could not write\")?;\n    \
         io.println(ctx, word()).mapErr(fn(_e) => \"could not write\")\n}\n",
    );
    scratch.write(
        "cmd/other/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/look\"]\n    outputs: [{ platform: \"web\" }]\n}\n",
    );
    scratch.write(
        "cmd/other/main.buri",
        "from \"core/io\" import * as io;\n\
         from \"platform/effect\" import { Allocator, Stdout, Ui, Watch };\n\
         from \"ui/node\" import * as ui;\n\
         from \"web\" import { WebHost };\n\
         from \"//lib/look\" import { card };\n\n\
         export fn main(host: WebHost): Result<(), Str> {\n    \
         let ctx = context {\n        Allocator: host.alloc,\n        Stdout: host.stdout,\n        \
         Ui: host.ui,\n        Watch: host.watch,\n    };\n    \
         let _ = io.println(ctx, \"other\").mapErr(fn(_e) => \"could not write\")?;\n    \
         ui.mount(ctx, card([.MinWidth(.Px(300))], [ui.text({ content: .Const(\"other\") })]), [])\n}\n",
    );
    scratch
}

/// **Two entries and a second program share a styled helper, and each
/// artifact runs as its own.** Each page's stylesheet holds the class its own
/// call styles the helper with, and each artifact prints what its entry does.
#[test]
fn entries_and_programs_sharing_a_styled_helper_each_run_as_their_own() {
    let scratch = repository("shared-check-styled");
    scratch.run(&["build", "//..."]).ok();
    let sheet = |dir: &str| scratch.read(&format!(".buri/out/web/{dir}/main.css"));
    assert!(
        sheet("cmd/app").contains(".minw-285{min-width:285px}"),
        "{}",
        sheet("cmd/app")
    );
    assert!(
        sheet("cmd/other").contains(".minw-300{min-width:300px}"),
        "{}",
        sheet("cmd/other")
    );
    assert_eq!(
        scratch.exec_js_in("web", "cmd/app").ok().stdout,
        "page\nshared\n"
    );
    assert_eq!(scratch.exec_js("cmd/app").ok().stdout, "node\nshared\n");
    assert_eq!(
        scratch.exec_js_in("web", "cmd/other").ok().stdout,
        "other\n"
    );
}

/// **A program's artifacts are the same bytes whatever else the build holds.**
/// Built beside the other program, and built alone, each artifact is the
/// same: a helper's styles hold only the classes its own program gives it.
#[test]
fn a_programs_artifacts_do_not_depend_on_what_else_is_built() {
    let scratch = repository("shared-check-hermetic");
    scratch.run(&["build", "//..."]).ok();
    let out = scratch.path(".buri/out");
    let together = crate::programs_at_once::files(&out);
    std::fs::remove_dir_all(scratch.path(".buri")).unwrap();
    scratch.run(&["build", "//cmd/app"]).ok();
    scratch.run(&["build", "//cmd/other"]).ok();
    let alone = crate::programs_at_once::files(&out);
    assert_eq!(
        together.keys().collect::<Vec<_>>(),
        alone.keys().collect::<Vec<_>>()
    );
    for (path, bytes) in &together {
        assert!(alone[path] == *bytes, "{path} differs");
    }
}

/// **A cold build loads each module once, and draws the style graph once for
/// the check and once for each program**, however many entries reach them.
/// There are three modules: the library and each program's `main.buri`. A
/// program's styles come from its own callers alone, so each draws its own
/// graph; the check of the library draws one over everything. When each
/// output loaded and styled its whole program again, this was 9 modules and 4
/// graphs.
#[test]
fn a_cold_build_of_programs_sharing_a_library_loads_each_module_once() {
    let scratch = repository("shared-check-once");
    let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    let all = run.all();
    let count = |what: &str| {
        all.lines()
            .find_map(|l| l.strip_prefix(what))
            .map(|n| n.trim().to_string())
    };
    assert_eq!(
        count("modules loaded ").as_deref(),
        Some("3"),
        "{}",
        indent(&all)
    );
    assert_eq!(
        count("style graphs drawn ").as_deref(),
        Some("3"),
        "{}",
        indent(&all)
    );
}

/// What `buri build <label>` says on standard error, alone.
fn alone(scratch: &Scratch, label: &str) -> String {
    scratch.run(&["build", label]).stderr.clone()
}

/// **An entry that doesn't fit its platform is refused on its own.** The node
/// entry takes the page's host: the build says what building that binary alone
/// says, and the page beside it and the other program still run.
#[test]
fn an_entry_that_does_not_fit_its_platform_is_refused_alone() {
    let scratch = repository("shared-check-entry");
    let main = scratch.read("cmd/app/main.buri").replace(
        "export fn main(host: NodeHost)",
        "export fn main(host: WebHost)",
    );
    scratch.write("cmd/app/main.buri", &main);
    let run = scratch.run(&["build", "//..."]);
    run.exits(1).says("cmd/app/main.buri:");
    assert_eq!(run.stderr, alone(&scratch, "//cmd/app"));
    assert_eq!(
        scratch.exec_js_in("web", "cmd/app").ok().stdout,
        "page\nshared\n"
    );
    assert_eq!(
        scratch.exec_js_in("web", "cmd/other").ok().stdout,
        "other\n"
    );
}

/// **A type error in a shared library is reported once, however many targets
/// reach it**, as each reports it alone, and the same way on every run.
#[test]
fn a_type_error_in_a_shared_library_is_reported_once() {
    let scratch = repository("shared-check-error");
    let lib = scratch
        .read("lib/look/lib.buri")
        .replace("    \"shared\"\n", "    1\n");
    scratch.write("lib/look/lib.buri", &lib);
    let run = scratch.run(&["build", "//..."]);
    run.exits(1).says("lib/look/lib.buri:");
    let at = "--> lib/look/lib.buri:9:23";
    assert_eq!(run.stderr.matches(at).count(), 1, "{}", indent(&run.stderr));
    for label in ["//cmd/app", "//cmd/other", "//lib/look"] {
        assert_eq!(alone(&scratch, label).matches(at).count(), 1);
    }
    assert_eq!(scratch.run(&["build", "//..."]).stderr, run.stderr);
}

/// A native program at `cmd/<name>` that depends on `//lib/named`, holding
/// `types` and a `main` that keeps a `Label` and a `Named` in options.
fn native(scratch: &Scratch, name: &str, types: &str, label: &str) {
    scratch.write(
        &format!("cmd/{name}/BUILD.buri"),
        "binary {\n    dependencies: [\"//lib/named\"]\n    \
         outputs: [{ platform: \"native\" }]\n}\n",
    );
    scratch.write(
        &format!("cmd/{name}/main.buri"),
        &format!(
            "from \"core/io\" import * as io;\n\
             from \"native\" import {{ NativeHost }};\n\
             from \"platform/effect\" import {{ Allocator, Stdout }};\n\
             from \"//lib/named\" import {{ Named, first }};\n\n\
             {types}\n\n\
             export fn main(host: NativeHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
             let label: Option<Label> = .Some({label});\n    \
             let named = first([Named {{ name: \"named\", n: 1 }}]);\n    \
             let kept = [label, label];\n    \
             let text = match (label) {{ .Some(l) => l.text, .None => \"none\" }};\n    \
             let name = match (named) {{ .Some(n) => n.name, .None => \"none\" }};\n    \
             io.println(ctx, \"${{text}} ${{name}} ${{kept.length()}}\").mapErr(fn(_e) => \"could not write\")\n}}\n"
        ),
    );
}

/// **A native program's executable is the same bytes whatever else the build
/// holds.** `//cmd/a` declares types of its own, and `//cmd/b` keeps values of
/// its own and the library's in options: built beside `//cmd/a` and built
/// alone, `//cmd/b` is the same executable, and prints the same.
#[test]
fn a_native_programs_executable_does_not_depend_on_what_else_is_built() {
    let scratch = Scratch::repo("shared-check-native");
    scratch.write(
        "lib/named/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/named/lib.buri",
        "export struct Named { export name: Str, export n: Int }\n\n\
         export fn first(xs: [Named]): Option<Named> {\n    xs.get(0)\n}\n",
    );
    native(
        &scratch,
        "a",
        "struct One { a: Str }\nstruct Two { b: Option<One> }\n\
         struct Label { text: Str, other: Option<Two> }",
        "Label { text: \"label\", other: .None }",
    );
    native(
        &scratch,
        "b",
        "struct Label { text: Str }",
        "Label { text: \"label\" }",
    );
    let out = scratch.path(".buri/out");
    scratch.run(&["build", "//..."]).ok();
    let together = crate::programs_at_once::files(&out);
    std::fs::remove_dir_all(scratch.path(".buri")).unwrap();
    scratch.run(&["build", "//cmd/b"]).ok();
    let alone = crate::programs_at_once::files(&out);
    let b: Vec<&String> = alone.keys().filter(|p| p.contains("cmd/b")).collect();
    assert!(!b.is_empty(), "{:?}", alone.keys());
    for path in b {
        assert!(together[path] == alone[path], "{path} differs");
        if path.ends_with("/b") {
            let run = std::process::Command::new(out.join(path)).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&run.stdout), "label named 2\n");
        }
    }
}

/// A chain of `n` UI libraries and a web program `cmd/p<k>` for each, which
/// shows the views of the first `k + 1`. Each library's `frame` adds its own
/// padding and hands the styles on to the one before, through a generic
/// helper, and the first gives them a node. So which classes a frame is
/// handed depends on which programs reach it.
fn ui_programs(scratch: &Scratch, n: usize) {
    for k in 0..n {
        let (deps, frame) = match k.checked_sub(1) {
            Some(before) => (
                match before {
                    0 => String::from("    dependencies: [\"//lib/u0\"]\n"),
                    _ => format!("    dependencies: [\"//lib/u{before}\", \"//lib/u0\"]\n"),
                },
                format!(
                    "from \"//lib/u{before}\" import * as before;\n\
                     from \"//lib/u0\" import {{ kept }};\n\n\
                     export fn frame<C>(styles: [Style], children: [Node<C>]): Node<C> {{\n    \
                     before.frame(kept([.Group(styles), .Padding(.Px({k}))]), children)\n}}\n"
                ),
            ),
            None => (
                String::new(),
                String::from(
                    "from \"ui/node\" import * as ui;\n\n\
                     export fn kept<T>(value: T): T {\n    value\n}\n\n\
                     export fn frame<C>(styles: [Style], children: [Node<C>]): Node<C> {\n    \
                     ui.stack({ styles: [.Group(styles)], children: children })\n}\n",
                ),
            ),
        };
        let px = 300 + k;
        scratch.write(
            &format!("lib/u{k}/BUILD.buri"),
            &format!("library {{\n{deps}    visibility: [\"//visibility:public\"]\n}}\n"),
        );
        scratch.write(
            &format!("lib/u{k}/lib.buri"),
            &format!(
                "from \"ui/node\" import {{ Node }};\n\
                 from \"ui/style\" import {{ Style }};\n\
                 {frame}\n\
                 let width: Style = .MinWidth(.Px({px}));\n\n\
                 export fn view<C>(children: [Node<C>]): Node<C> {{\n    \
                 frame([width], children)\n}}\n"
            ),
        );
        let shown: Vec<usize> = (0..=k).collect();
        let deps = shown.iter().map(|j| format!("\"//lib/u{j}\""));
        let imports = shown
            .iter()
            .map(|j| format!("from \"//lib/u{j}\" import * as u{j};\n"));
        let views = shown.iter().map(|j| format!("u{j}.view([])"));
        scratch.write(
            &format!("cmd/p{k}/BUILD.buri"),
            &format!(
                "binary {{\n    dependencies: [{}]\n    outputs: [{{ platform: \"web\" }}]\n}}\n",
                deps.collect::<Vec<_>>().join(", ")
            ),
        );
        scratch.write(
            &format!("cmd/p{k}/main.buri"),
            &format!(
                "from \"platform/effect\" import {{ Allocator, Stdout, Ui, Watch }};\n\
                 from \"ui/node\" import * as ui;\n\
                 from \"web\" import {{ WebHost }};\n\
                 {}\n\
                 export fn main(host: WebHost): Result<(), Str> {{\n    \
                 let ctx = context {{\n        Allocator: host.alloc,\n        \
                 Stdout: host.stdout,\n        Ui: host.ui,\n        Watch: host.watch,\n    }};\n    \
                 ui.mount(ctx, ui.stack({{ styles: [], children: [{}] }}), [])\n}}\n",
                imports.collect::<String>(),
                views.collect::<Vec<_>>().join(", ")
            ),
        );
    }
}

/// **Programs sharing a chain of UI libraries each get the styles they get
/// alone.** Each program's stylesheet holds the widths of the views it shows
/// and not the next program's, and every artifact is the same bytes built beside the others
/// and built alone.
#[test]
fn programs_sharing_ui_libraries_are_each_styled_as_alone() {
    let scratch = Scratch::repo("shared-check-ui-chain");
    ui_programs(&scratch, 4);
    scratch.run(&["build", "//..."]).ok();
    let out = scratch.path(".buri/out");
    for k in 0..4 {
        let sheet = scratch.read(&format!(".buri/out/web/cmd/p{k}/main.css"));
        for px in 300..=300 + k {
            assert!(
                sheet.contains(&format!(".minw-{px}{{min-width:{px}px}}")),
                "{sheet}"
            );
        }
        assert!(!sheet.contains(&format!("minw-{}", 301 + k)), "{sheet}");
    }
    let together = crate::programs_at_once::files(&out);
    std::fs::remove_dir_all(scratch.path(".buri")).unwrap();
    for k in 0..4 {
        scratch.run(&["build", &format!("//cmd/p{k}")]).ok();
    }
    let alone = crate::programs_at_once::files(&out);
    assert_eq!(
        together.keys().collect::<Vec<_>>(),
        alone.keys().collect::<Vec<_>>()
    );
    for (path, bytes) in &together {
        assert!(alone[path] == *bytes, "{path} differs");
    }
}

/// The `style declarations walked` count of a profiled cold
/// `buri build <label>`.
fn styles_walked(scratch: &Scratch, label: &str) -> u64 {
    work_count(scratch, label, "style declarations walked")
}

/// The count `BURI_PROFILE` reports for `work` in a cold build of `label`.
fn work_count(scratch: &Scratch, label: &str, work: &str) -> u64 {
    std::fs::remove_dir_all(scratch.path(".buri")).ok();
    let run = scratch.run_with_env(&["build", label], &[("BURI_PROFILE", "1")]);
    run.ok();
    let all = run.all();
    all.lines()
        .find_map(|l| l.strip_prefix(work)?.strip_prefix(' '))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no `{work}`:\n{}", indent(&all)))
}

/// **Programs sharing UI libraries walk only what's new to each.** Each
/// program's restyle walked every styled declaration it holds again, so four
/// more programs over the same chain walked four programs' worth. Now each
/// takes what the restyles before it found, and walks only its own library
/// and `main`, fewer declarations than one program walks alone.
#[test]
fn programs_sharing_ui_libraries_walk_only_what_is_new_to_each() {
    let few = Scratch::repo("shared-check-styles-few");
    ui_programs(&few, 2);
    let many = Scratch::repo("shared-check-styles-many");
    ui_programs(&many, 6);
    let alone = styles_walked(&many, "//cmd/p5");
    let (few, many) = (styles_walked(&few, "//..."), styles_walked(&many, "//..."));
    assert!(
        many - few < alone,
        "two programs walk {few}, six walk {many}, and the last alone {alone}"
    );
}

/// **The first program a build restyles keeps its style graph as it drew it.**
/// What each restyle kept was numbered again into what the ones before it
/// kept, the first's whole graph too, though nothing was kept before it. Now
/// only the later programs' parts are numbered again, fewer reads than one
/// program numbers alone.
#[test]
fn the_first_restyle_keeps_its_graph_as_drawn() {
    let scratch = Scratch::repo("shared-check-styles-renumbered");
    ui_programs(&scratch, 2);
    let alone = work_count(&scratch, "//cmd/p0", "style reads numbered");
    let renumbered = work_count(&scratch, "//...", "style reads renumbered");
    assert!(
        renumbered < alone,
        "two programs number {renumbered} reads again, and the first alone numbers {alone}"
    );
}

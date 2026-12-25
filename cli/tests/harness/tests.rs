//! Unit tests for `cli/tests/harness/`.
//!
//! Included only from `cli/tests/ci.rs` so these pure-Rust harness self-tests
//! compile and run once per `cargo test` invocation instead of being duplicated
//! across all 14 integration test binaries that include `cli/tests/harness/`.

mod hang {
    /// The cap, proved to fire on a child that will certainly not answer, and
    /// proved not to on one that is working.
    ///
    /// A gate that has never been seen to fire is a gate nobody can tell from a
    /// no-op — which is the whole lesson of the file this module replaced. So:
    /// `sleep 600` under a cap of a fifth of a second, and the progress rule fed by
    /// hand. Every test here is fast and deterministic, and the set costs a fifth
    /// of a second in each of the thirteen binaries that include this harness — so
    /// the halves that need a real busy process live in `ci.rs`, which is one
    /// binary, and are named from `work_is_a_reading_that_moved` below.
    mod hang_tests {
        use crate::harness::hang::*;
        use std::io::Read;
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        /// A child's output that could not be read is a failure that says why,
        /// not output that reads as empty.
        #[test]
        #[should_panic(expected = "reading a child's output failed after 2 bytes: bad descriptor")]
        fn a_failed_read_of_a_childs_output_says_so() {
            struct Failing(bool);
            impl Read for Failing {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    if std::mem::replace(&mut self.0, true) {
                        return Err(std::io::Error::other("bad descriptor"));
                    }
                    buf[..2].copy_from_slice(b"hi");
                    Ok(2)
                }
            }
            Pipe::of(0, "stdout", Some(Failing(false))).take();
        }

        #[test]
        fn the_cap_fires_and_names_what_it_killed() {
            let mut child = std::process::Command::new("sleep")
                .arg("600")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("`sleep` is on PATH");
            let id = child.id();
            let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                wait_capped(&mut child, "sleep 600", Duration::from_millis(200))
            }));

            let panic =
                fired.expect_err("a child that sleeps for ten minutes outlives a 200ms cap");
            let said = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("");
            assert!(
                said.contains("the hang cap fired") && said.contains("sleep 600"),
                "the cap fired and did not say what it killed: {said:?}"
            );
            assert!(
                said.contains("the_cap_fires_and_names_what_it_killed"),
                "the cap fired and did not name the test it fired in, which is the one thing a \
                 job-level timeout cannot do: {said:?}"
            );
            // Where it was waiting, for a hang nobody can look at again.
            let waiting = if cfg!(target_os = "macos") {
                "nanosleep"
            } else {
                "system call"
            };
            assert!(
                said.contains(&format!("process {id}, `")) && said.contains(waiting),
                "the cap fired and did not say where `sleep` was waiting: {said:?}"
            );

            // Killed, not merely abandoned: `wait_capped` reaps the child before it
            // panics, so a second `wait` here would have nothing to reap. What is
            // asserted instead is that the process id is gone.
            let alive = std::process::Command::new("kill")
                .args(["-0", &id.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("`kill` is on PATH");
            assert!(
                !alive.success(),
                "the cap fired and left process {id} running"
            );
        }

        /// A command run under Valgrind gets Valgrind's ceilings, whether or not
        /// the environment asks for a tool: the Valgrind tool's own rerun
        /// command doesn't set it.
        #[test]
        fn a_command_under_valgrind_gets_valgrinds_ceilings() {
            let cap = Duration::from_secs(1);
            let under = Bounds::of(&std::process::Command::new("/usr/bin/valgrind"), cap);
            let half = machine().map_or(u64::MAX, |m| m / 2);
            assert_eq!(under.memory, (memory() * VALGRIND.1).min(half));
            assert_eq!(under.work, WORK * VALGRIND.0);
            assert_eq!(under.idle, cap);
        }

        /// No tree may hold more than half the machine, so a swelling one is
        /// killed by name before it takes the runner, and its log, with it.
        #[test]
        fn no_ceiling_lets_a_tree_hold_more_than_half_the_machine() {
            let machine = machine().expect("the host says how much memory it has");
            let cap = Duration::from_secs(1);
            for (which, bounds) in [
                (
                    "standard",
                    Bounds::of(&std::process::Command::new("buri"), cap),
                ),
                (
                    "Valgrind's",
                    Bounds::of(&std::process::Command::new("/usr/bin/valgrind"), cap),
                ),
            ] {
                assert!(
                    bounds.memory <= machine / 2,
                    "the {which} ceiling is {} MiB on a machine of {} MiB",
                    bounds.memory >> 20,
                    machine >> 20
                );
            }
        }

        /// A zero cap fires however fast the child is. Here the child has already
        /// exited before the wait begins, which is the race a fast `buri build`
        /// used to win.
        #[test]
        fn a_zero_cap_fires_on_a_child_that_has_already_exited() {
            let mut child = std::process::Command::new("true")
                .spawn()
                .expect("`true` is on PATH");
            exited_unreaped(child.id());
            let verdict = watch(&mut child, "true", Bounds::idle(Duration::ZERO))
                .expect_err("a zero cap let a child through");
            assert!(
                verdict.verdict().contains("was killed"),
                "{}",
                verdict.verdict()
            );
        }

        /// Blocks until `pid` has exited, leaving it for its parent to reap.
        fn exited_unreaped(pid: u32) {
            // `waitid(P_PID, pid, &info, WEXITED | WNOWAIT)`.
            unsafe extern "C" {
                fn waitid(idtype: i32, id: u32, info: *mut u64, options: i32) -> i32;
            }
            const P_PID: i32 = 1;
            #[cfg(target_os = "macos")]
            const OPTIONS: i32 = 0x04 | 0x20;
            #[cfg(not(target_os = "macos"))]
            const OPTIONS: i32 = 0x04 | 0x0100_0000;
            let mut info = [0u64; 32];
            assert_eq!(
                unsafe { waitid(P_PID, pid, info.as_mut_ptr(), OPTIONS) },
                0,
                "waitid failed"
            );
        }

        /// A child that answers is waited for, not capped, and its status comes
        /// back — the other half of the claim, and the one every invocation in
        /// this suite depends on.
        #[test]
        fn a_child_that_answers_is_left_alone() {
            let mut cmd = std::process::Command::new("echo");
            cmd.arg("hello");
            let out = capped_output(cmd, "echo hello", cap());
            assert!(out.status.success());
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hello");
        }

        /// **The rule the cap turns on, with the machine taken out of it.**
        ///
        /// Runnable is enough on its own; otherwise a reading that rose by the
        /// threshold is work, one that stood still is not, and one that *fell* is a
        /// descendant exiting, which is work too. Fed by hand rather than by a
        /// process, because every version of this fed by a real one has been a
        /// flake: a spinning child can go a fifth of a second without a tick on a
        /// loaded runner, and on macOS its counters can lag by seconds whatever the
        /// load. `ci.rs` holds the two halves that need real processes — that the
        /// reading tells a spinner from a sleeper, and that a sleeping tree is
        /// still killed — and it is one binary rather than thirteen.
        #[test]
        fn work_is_a_reading_that_moved() {
            let cap = Duration::from_secs(300);
            let busy = busy_enough(cap);
            assert_eq!(busy, Duration::from_secs(3), "one per cent of five minutes");
            let asleep = |spent: u64| {
                Some(Look {
                    runnable: false,
                    spent: Duration::from_secs(spent),
                    memory: 0,
                })
            };
            let start = Instant::now();
            let mut progress = Progress {
                at: start,
                spent: None,
                runnable: false,
                next: start,
            };

            // The first reading starts the clock rather than running against it.
            let first = start + Duration::from_secs(1);
            progress.note(first, asleep(10), busy);
            assert_eq!(progress.at, first);

            // Two seconds of work in a minute, from a tree that is asleep, is a
            // hang: the mark stays put.
            let quiet = first + Duration::from_secs(60);
            progress.note(quiet, asleep(12), busy);
            assert_eq!(progress.at, first);

            // And the second that follows it counts, because what a reading is
            // compared against is the last mark rather than the last reading. A
            // tree spending a little the whole time is spending it.
            let later = quiet + Duration::from_secs(60);
            progress.note(later, asleep(13), busy);
            assert_eq!(
                progress.at, later,
                "13s against a 10s mark is the 3s threshold, exactly"
            );

            // A sum that fell is a subprocess that finished and took its time with
            // it. Reading that as silence would kill a build for making progress.
            let shrunk = later + Duration::from_secs(60);
            progress.note(shrunk, asleep(1), busy);
            assert_eq!(progress.at, shrunk);

            // A host that will not say leaves the clock alone, so the cap falls
            // back to the wall clock it was before any of this.
            progress.note(shrunk + Duration::from_secs(60), None, busy);
            assert_eq!(progress.at, shrunk);
        }

        /// **A runnable tree is working, whatever the clock says about it.**
        ///
        /// The half the processor-time rule cannot state, and the one that
        /// separates a starved machine from a stuck build: a thread queued for a
        /// core is runnable at nought per cent of one, so a reading that says
        /// "runnable" moves the mark whether the time moved or not.
        #[test]
        fn a_runnable_tree_is_never_stuck() {
            let cap = Duration::from_secs(300);
            let busy = busy_enough(cap);
            let start = Instant::now();
            let mut progress = Progress {
                at: start,
                spent: None,
                runnable: false,
                next: start,
            };

            // A first reading, and then an hour of a tree that is runnable and has
            // spent nothing at all — which is what a starved spinner looks like,
            // and what a mac's lagging counters make an ordinary one look like.
            progress.note(
                start,
                Some(Look {
                    runnable: false,
                    spent: Duration::ZERO,
                    memory: 0,
                }),
                busy,
            );
            for minute in 1..=60 {
                let now = start + Duration::from_secs(60 * minute);
                progress.note(
                    now,
                    Some(Look {
                        runnable: true,
                        spent: Duration::ZERO,
                        memory: 0,
                    }),
                    busy,
                );
                assert_eq!(
                    progress.at, now,
                    "a runnable tree was left behind by the clock"
                );
            }

            // The moment it stops being runnable and stops spending, the mark stops
            // moving — and the cap is what fires on that.
            let asleep = start + Duration::from_secs(60 * 61);
            progress.note(
                asleep,
                Some(Look {
                    runnable: false,
                    spent: Duration::ZERO,
                    memory: 0,
                }),
                busy,
            );
            assert_eq!(progress.at, start + Duration::from_secs(60 * 60));
        }

        /// The default is the period the deleted `nextest.toml` named, and the
        /// override is read rather than remembered.
        ///
        /// Both arms assert. A test that returned quietly when the variable is set
        /// would be a skip, and this repository has a name for those.
        #[test]
        fn the_default_cap_is_the_period_the_deleted_config_named() {
            match std::env::var("BURI_HANG_SECS") {
                Err(_) => assert_eq!(cap(), Duration::from_secs(300)),
                Ok(text) => {
                    let secs: u64 = text.trim().parse().expect("BURI_HANG_SECS is a number");
                    assert_eq!(cap(), Duration::from_secs(secs));
                }
            }
        }
    }
}

mod case {
    mod cross_runtime_tests {
        use crate::harness::case::names_a_linux_variant;
        use crate::harness::{case_dirs, tests_dir};

        #[test]
        fn only_a_corpus_that_names_a_linux_variant_warms_the_cross_runtime() {
            let warms = |name: &str| {
                case_dirs(&tests_dir().join(name), "CASE.textproto", 1)
                    .iter()
                    .any(|case| names_a_linux_variant(case))
            };
            assert!(warms("repositories/cli"));
            assert!(!warms("repositories/query"));
            assert!(!warms("repositories/hermeticity"));
        }
    }

    mod placeholder_tests {
        use crate::harness::case::*;
        use std::path::Path;

        /// Everything a case writes, in one string, so the substitution is
        /// exercised on the shapes it actually meets.
        const CASE: &str = "run { args: [\"build\", \"//cmd/native\", \
                            \"--output=native/{{CROSS_VARIANT}}\"] }\n\
                            { platform: \"native\", variant: \"{{CROSS_VARIANT}}\" },\n";

        fn subst(host: &str) -> Subst {
            Subst::of("test", host, &[CASE.to_string()])
        }

        /// The promise the table makes, and the only one a case rests on: the
        /// cross variant is not the host's.
        #[test]
        fn the_cross_variant_is_never_the_host() {
            for host in ["macos", "linux", "windows"] {
                let (host_os, cross) = platforms_for(host);
                assert_ne!(
                    host_os,
                    Some(cross.os),
                    "{host}: the cross variant is the host's"
                );
            }
        }

        /// The one thing in a golden no placeholder can stand in for is a caret
        /// run: `^^^^` is as wide as the source text it underlines, and that text
        /// is a filled-in fixture. So the two hosts have to spell every cross fact
        /// at the same width, or a golden recorded on one would not hold on the
        /// other.
        #[test]
        fn the_two_hosts_spell_every_fact_at_the_same_width() {
            for (mac, lin) in families("macos").iter().zip(&families("linux")) {
                for ((name, here), (also, there)) in mac.iter().zip(lin) {
                    assert_eq!(name, also, "the two hosts have different vocabularies");
                    assert_eq!(
                        here.len(),
                        there.len(),
                        "`{{{{{name}}}}}` is {here:?} here and {there:?} on Linux, and the two are \
                         different widths — a recorded caret run would not line up"
                    );
                }
            }
        }

        /// A mac fills in Linux; the CI runner this is written for fills in macOS.
        /// The Linux answer is the one that cannot be observed by running the
        /// suite here, so it is asserted rather than run.
        #[test]
        fn each_host_gets_the_other_variant() {
            assert_eq!(
                subst("macos").fill("--output=native/{{CROSS_VARIANT}}"),
                "--output=native/linux-x86_64"
            );
            assert_eq!(
                subst("linux").fill("--output=native/{{CROSS_VARIANT}}"),
                "--output=native/macos-x86_64"
            );
            let host = Subst::of("test", "macos", &["{{HOST_VARIANT}}".to_string()]);
            assert!(host.fill("{{HOST_VARIANT}}").starts_with("macos-"));
        }

        /// The checked-in refusal, filled in for each host, quotes the line the
        /// filled-in fixture holds and underlines all of it. That is what a Linux
        /// runner compares, and a mac never runs the refusal, so it is asserted
        /// here for both hosts from the files themselves.
        #[test]
        fn the_cross_refusal_golden_expands_to_the_fixture_on_either_host() {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/repositories/cli/output_selection");
            let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).unwrap();
            let (fixture, golden) = (
                read("repo/cmd/native/BUILD.buri"),
                read("expected/native_cross.txt"),
            );
            for (host, cross) in [("linux", "macos-x86_64"), ("macos", "linux-x86_64")] {
                let s = Subst::of("test", host, &[fixture.clone(), golden.clone()]);
                let (fixture, golden) = (s.fill(&fixture), s.fill(&golden));
                assert!(
                    !golden.contains("{{"),
                    "{host}: a placeholder survived the fill"
                );
                assert!(
                    golden.starts_with(&format!("error: no native artifact for {cross} ")),
                    "{host}"
                );
                assert!(
                    golden.contains(&format!("build this output on a {cross} host")),
                    "{host}"
                );
                let quoted = golden
                    .lines()
                    .find_map(|l| l.strip_prefix("9 |         "))
                    .unwrap();
                assert_eq!(fixture.lines().nth(8).unwrap().trim(), quoted, "{host}");
                assert_eq!(
                    quoted,
                    format!("{{ platform: \"native\", variant: \"{cross}\" }},"),
                    "{host}"
                );
                let carets = golden
                    .lines()
                    .find_map(|l| l.strip_prefix("  |         "))
                    .unwrap();
                assert_eq!(
                    carets,
                    "^".repeat(quoted.len() - 1),
                    "{host}: the carets do not span the output"
                );
                assert!(
                    s.hide(&golden) == read("expected/native_cross.txt"),
                    "{host}: the round trip lost something"
                );
            }
            assert!(
                Subst::of("test", "linux", &["{{HOST_VARIANT}}".to_string()])
                    .fill("{{HOST_VARIANT}}")
                    .starts_with("linux-")
            );
        }

        /// What a Linux runner records is what the repository already holds. This
        /// is the round trip `BURI_BLESS=1` performs, with the host forced.
        #[test]
        fn blessing_records_the_placeholder_on_either_host() {
            let recorded = "error: no native artifact for {{CROSS_VARIANT}}\n \
                            --> cmd/native/BUILD.buri:6:9\n  \
                            = fix: build this output on a {{CROSS_PLATFORM}} host\n\
                            .buri/out/native/{{CROSS_VARIANT}}/cmd/native/native\n";
            for host in ["macos", "linux"] {
                let s = subst(host);
                let printed = s.fill(recorded);
                assert!(
                    !printed.contains("{{"),
                    "{host}: a placeholder survived the fill"
                );
                assert_eq!(
                    s.hide(&printed),
                    recorded,
                    "{host}: the round trip lost something"
                );
            }
        }

        /// Reverse substitution rewrites the toolchain's own output, so it may only
        /// touch whole tokens — and only for a case that declared the placeholder.
        #[test]
        fn only_whole_tokens_of_a_declared_placeholder_are_hidden() {
            let s = subst("macos");
            assert_eq!(
                s.hide("linuxish linux-x86_64 delinux /linux/"),
                "linuxish {{CROSS_VARIANT}} delinux /{{CROSS_PLATFORM}}/"
            );
            // A macOS host's own platform is not in this case's vocabulary, so it
            // is left exactly as the toolchain printed it.
            assert_eq!(s.hide("built for macos"), "built for macos");
            // And a case that declares nothing is the identity, which is what the
            // other hundred-odd cases in the corpus rely on.
            let none = Subst::of("test", "macos", &["doc: \"nothing\"".to_string()]);
            assert!(none.is_empty());
            assert_eq!(none.hide("linux x86_64 macos"), "linux x86_64 macos");
        }

        /// A capitalised name nobody defined is a typo, and a typo that survived
        /// would be a fixture holding a token no diagnostic can ever match.
        #[test]
        #[should_panic(expected = "is not a placeholder the harness knows")]
        fn an_unknown_placeholder_is_a_mistake_in_the_case() {
            Subst::of("test", "macos", &["--output={{CROSS_VARAINT}}".to_string()]);
        }

        /// `{{` means something in other languages, and a fixture is a program.
        #[test]
        fn lowercase_braces_are_not_placeholders() {
            assert!(placeholders("let x = {{ a: 1 }};").is_empty());
            assert_eq!(
                placeholders("{{CROSS_VARIANT}}"),
                vec!["CROSS_VARIANT".to_string()]
            );
        }
    }
}

mod sweep {
    mod sweep_tests {
        use crate::harness::sweep::*;
        use std::path::Path;
        use std::time::Duration;

        /// A test's own tree goes when the test passes, and stays when it fails.
        ///
        /// Nothing else takes it inside the run, and on Linux the native suite's
        /// trees came to 10 GB, which filled the x86_64 `release` job's disk (run
        /// 42000871073).
        #[test]
        fn a_tree_goes_when_its_test_passes_and_stays_when_it_fails() {
            let passed = owned("sweep-owned-test", "passed");
            std::fs::write(passed.join("file"), b"x").unwrap();
            let path = passed.to_path_buf();
            drop(passed);
            assert!(!path.exists(), "a passing test's tree was kept");

            let failed = std::thread::spawn(|| {
                let tree = owned("sweep-owned-test", "failed");
                let path = tree.to_path_buf();
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let _tree = tree;
                    panic!("a failing test");
                }));
                path
            })
            .join()
            .unwrap();
            assert!(failed.is_dir(), "a failing test's tree was taken");
            let _ = std::fs::remove_dir_all(failed.parent().unwrap());
        }

        /// The rule, both ways round: a tree nothing has written to for longer than
        /// the bound is taken, and one that is younger than it is left.
        ///
        /// The second half is the one that matters. A sweep that took everything
        /// would delete the trees of the `cargo test` run happening in the other
        /// shell — the case the per-process naming exists to make safe — and it
        /// would delete the directory a test that failed a moment ago is being read
        /// out of. Stated with the bound as a parameter, because the rule *is* the
        /// comparison: a bound of zero makes every tree abandoned and a bound of an
        /// hour makes none of them, which is the same question asked twice with a
        /// clock this test controls.
        #[test]
        fn a_tree_is_taken_only_when_nothing_has_written_to_it() {
            let root = std::env::temp_dir().join(format!(
                "buri-sweep-{}-{}",
                env!("CARGO_CRATE_NAME"),
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let tree = root.join("native-stencil-1234");
            std::fs::create_dir_all(tree.join("case")).unwrap();
            std::fs::write(root.join("loose-file"), b"not a tree").unwrap();

            sweep_dir(&root, Duration::from_secs(3600));
            assert!(
                tree.is_dir(),
                "a tree written to a moment ago is somebody's"
            );

            sweep_dir(&root, Duration::ZERO);
            assert!(!tree.exists(), "a tree older than the bound is nobody's");
            // A file is not a tree, and the sweep is over the scratch root rather
            // than over everything: whatever else is there is left alone.
            assert!(root.join("loose-file").is_file());

            let _ = std::fs::remove_dir_all(&root);
        }

        /// A test may claim its own name again, and another test asking for it
        /// fails at once, rather than racing the first one's build.
        #[test]
        fn two_tests_cannot_share_a_build_directory() {
            let ask = |test: &str| {
                std::thread::Builder::new()
                    .name(test.to_string())
                    .spawn(move || {
                        claim("sweep-claim-test", "shared/name");
                        claim("sweep-claim-test", "shared/name");
                    })
                    .unwrap()
                    .join()
            };
            assert!(
                ask("first").is_ok(),
                "a test could not claim its name twice"
            );
            let second = ask("second").expect_err("a second test took the name");
            assert_eq!(
                second.downcast_ref::<String>().map(String::as_str),
                Some(
                    "`first` and `second` both build in `sweep-claim-test/shared/name`; give each test its own name"
                )
            );
        }

        /// A second ask in the same run reads the first one's answer and computes
        /// nothing. The second ask goes past the process's own memory to the
        /// file, so it is the ask another process makes.
        #[test]
        fn a_run_computes_an_answer_once() {
            let name = format!("once-per-run-test-{}", std::process::id());
            let computed = std::cell::Cell::new(0);
            let ask = |answer: &str| {
                once_per_run(&name, || {
                    computed.set(computed.get() + 1);
                    answer.to_string()
                })
            };
            let first = ask("é 🙂\nover two lines");
            let second = ask("another answer");
            assert_eq!(computed.get(), 1, "the second ask computed again");
            assert_eq!(first, "é 🙂\nover two lines");
            assert_eq!(second, first, "the second ask read something else");
            let _ = std::fs::remove_dir_all(
                Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", run_name())),
            );
        }

        /// The kept trees are never taken whole. A stale program in the store is
        /// taken on its own, and this binary's runtime archive stays.
        #[test]
        fn the_kept_trees_are_swept_by_entry() {
            let root = std::env::temp_dir().join(format!(
                "buri-sweep-kept-{}-{}",
                env!("CARGO_CRATE_NAME"),
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let program = root.join(kept::PROGRAMS).join("0123abcd");
            let archive = root.join(kept::archive_dir_name());
            std::fs::create_dir_all(&program).unwrap();
            std::fs::create_dir_all(&archive).unwrap();

            sweep_dir(&root, Duration::ZERO);
            assert!(archive.is_dir(), "this binary's archive is kept");
            assert!(root.join(kept::PROGRAMS).is_dir(), "the store is kept");
            assert!(
                !program.exists(),
                "a program nothing has run for the bound is taken"
            );

            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

mod kept {
    mod kept_tests {
        use crate::harness::sweep::kept::*;
        use std::fs::File;
        use std::path::Path;
        use std::time::Duration;

        /// Two links that produced the same bytes run as one file, and a link that
        /// produced other bytes does not.
        #[test]
        fn the_same_bytes_are_the_same_file() {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("kept-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            // Unique to this process, so no other run's entry can match.
            let text = format!(
                "kept {} {:?}",
                std::process::id(),
                std::time::SystemTime::now()
            );
            let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
            std::fs::write(&a, &text).unwrap();
            std::fs::write(&b, &text).unwrap();
            std::fs::write(&c, format!("{text} and more")).unwrap();
            settle(&a);
            settle(&b);
            settle(&c);
            let file = |p: &Path| std::fs::canonicalize(p).unwrap();
            assert_eq!(file(&a), file(&b));
            assert_ne!(file(&a), file(&c));
            assert_eq!(std::fs::read_to_string(&b).unwrap(), text);
            let _ = std::fs::remove_dir_all(&root);
        }

        /// A program's stylesheet is part of what it is: the same executable with
        /// another sheet is another entry, and the sheet is beside the kept file.
        #[test]
        fn the_stylesheet_is_kept_with_the_program() {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("kept-sheet-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let text = format!(
                "sheet {} {:?}",
                std::process::id(),
                std::time::SystemTime::now()
            );
            let (a, b) = (root.join("a/program"), root.join("b/program"));
            for (binary, sheet) in [(&a, "p { color: red }"), (&b, "p { color: blue }")] {
                std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
                std::fs::write(binary, &text).unwrap();
                std::fs::write(binary.with_extension("css"), sheet).unwrap();
                settle(binary);
            }
            let file = |p: &Path| std::fs::canonicalize(p).unwrap();
            assert_ne!(file(&a), file(&b));
            assert_eq!(
                std::fs::read_to_string(file(&b).with_extension("css")).unwrap(),
                "p { color: blue }"
            );
            let _ = std::fs::remove_dir_all(&root);
        }

        /// A second build with the same key gets the first one's file and builds
        /// nothing; another key builds its own.
        #[test]
        fn a_key_is_built_once() {
            let key = format!(
                "built-once-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let builds = std::cell::Cell::new(0);
            let build = |text: &'static str| {
                let builds = &builds;
                move |path: &Path| {
                    builds.set(builds.get() + 1);
                    std::fs::write(path, text).unwrap();
                }
            };
            let first = built_once(&key, "file", build("first"));
            let second = built_once(&key, "file", build("second"));
            assert_eq!(builds.get(), 1, "the same key built twice");
            assert_eq!(first, second);
            assert_eq!(std::fs::read_to_string(&second).unwrap(), "first");
            let other = built_once(&format!("{key}-other"), "file", build("other"));
            assert_eq!(builds.get(), 2, "another key reused a build");
            assert_eq!(std::fs::read_to_string(&other).unwrap(), "other");
            // `<store>/<key>/home/file`: the entry goes, the store stays
            for path in [&first, &other] {
                let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
            }
        }

        /// The sweep takes an entry nothing has used, and leaves one whose lock is
        /// held.
        #[test]
        fn a_held_entry_is_not_swept() {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("kept-sweep-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let (held, free) = (root.join("held"), root.join("free"));
            for entry in [&held, &free] {
                std::fs::create_dir_all(entry).unwrap();
                std::fs::write(entry.join("lock"), b"").unwrap();
            }
            let lock = File::options()
                .append(true)
                .open(held.join("lock"))
                .unwrap();
            lock.lock_shared().unwrap();
            sweep_store(&root, Duration::ZERO);
            assert!(held.is_dir(), "an entry being handed out was taken");
            assert!(!free.exists(), "an entry nothing used was kept");
            drop(lock);
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

mod pool {
    mod pool_tests {
        use crate::harness::hang::CappedChild;
        use crate::harness::pool::*;
        use std::io::{BufRead, Write};
        use std::path::{Path, PathBuf};
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Mutex};
        use std::time::Duration;

        /// The answers are the items', in the items' order, however the work landed
        /// on the threads.
        #[test]
        fn the_answers_come_back_in_the_order_the_items_were_in() {
            let items: Vec<usize> = (0..200).collect();
            assert_eq!(
                map(&items, |n| n * 2),
                items.iter().map(|n| n * 2).collect::<Vec<_>>()
            );
        }

        /// Never more cases in flight than the machine is wide, which is the claim
        /// the gate exists to make.
        #[test]
        fn no_more_cases_run_at_once_than_there_are_permits() {
            static LIVE: AtomicUsize = AtomicUsize::new(0);
            static PEAK: AtomicUsize = AtomicUsize::new(0);
            let items: Vec<usize> = (0..64).collect();
            map(&items, |_| {
                let live = LIVE.fetch_add(1, Ordering::SeqCst) + 1;
                PEAK.fetch_max(live, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(2));
                LIVE.fetch_sub(1, Ordering::SeqCst);
            });
            assert!(
                PEAK.load(Ordering::SeqCst) <= width(),
                "{} cases ran at once on a machine {} wide",
                PEAK.load(Ordering::SeqCst),
                width()
            );
        }

        /// The first case to panic *in the corpus's order* is the one the run
        /// reports, whichever thread reached its own panic first.
        #[test]
        fn the_earliest_panic_is_the_one_raised() {
            let items: Vec<usize> = (0..40).collect();
            let raised = std::panic::catch_unwind(|| {
                map(&items, |n| {
                    if *n == 7 || *n == 23 {
                        panic!("case {n} is broken");
                    }
                })
            })
            .expect_err("a panicking case fails the run");
            let said = raised
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_default();
            assert_eq!(said, "case 7 is broken");
        }

        /// Set in the busy process the test below starts: the pool it fills.
        const BUSY: &str = "BURI_POOL_BUSY";

        #[derive(Debug, PartialEq)]
        enum Seen {
            BusyTook,
            WaiterTook,
        }

        /// A process waiting for a seat gets the next one a busy process frees,
        /// rather than the busy process taking it back. Counted in seats handed
        /// out, not time: the busy process is this test binary, run again, holding
        /// both seats of a private pool and ending one case per line it reads.
        #[test]
        fn a_waiting_process_gets_the_next_seat_a_busy_one_frees() {
            if let Some(dir) = std::env::var_os(BUSY) {
                return busy(Path::new(&dir));
            }
            let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("pool-fairness-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let pool = &Pool::at(&dir, 2);
            let this = module_path!().split_once("::").unwrap().1;
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("{this}::a_waiting_process_gets_the_next_seat_a_busy_one_frees"),
                ])
                .arg("--nocapture")
                .env(BUSY, &dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut ends = child.stdin.take().unwrap();
            let out = child.stdout.take().unwrap();
            let (seen, events) = mpsc::channel();
            let took = seen.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    if line.starts_with("took") && took.send(Seen::BusyTook).is_err() {
                        return;
                    }
                }
            });
            // Only a hang guard: the order of events is the assertion.
            let next = || {
                events
                    .recv_timeout(Duration::from_secs(120))
                    .expect("the pool hung")
            };
            assert_eq!((next(), next()), (Seen::BusyTook, Seen::BusyTook));

            let (release, released) = mpsc::channel::<()>();
            let released = Mutex::new(released);
            let mut taken_back = 0;
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    map_in(pool, &[()], |_| {
                        seen.send(Seen::WaiterTook).unwrap();
                        released.lock().unwrap().recv().unwrap();
                    })
                });
                while pool.waiting.load(Ordering::SeqCst) == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                while taken_back < 20 {
                    writeln!(ends).unwrap();
                    match next() {
                        Seen::BusyTook => taken_back += 1,
                        Seen::WaiterTook => break,
                    }
                }
                // Lets both sides finish, whatever happened.
                drop(ends);
                release.send(()).unwrap();
            });
            assert!(child.capped_wait().unwrap().success());
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(
                taken_back, 0,
                "the busy process took back {taken_back} seats while another waited"
            );
        }

        /// Fills both seats of the pool at `dir` and keeps them filled, ending one
        /// case per line on stdin, every case at once when stdin closes.
        fn busy(dir: &Path) {
            let items: Vec<usize> = (0..100).collect();
            map_in(&Pool::at(dir, 2), &items, |n| {
                println!("took {n}");
                std::io::stdin().read_line(&mut String::new()).unwrap();
            });
        }
    }
}

mod shard {
    mod shard_tests {
        use crate::harness::shard::*;

        #[test]
        fn the_shards_are_the_items_in_order_each_once() {
            for len in 0..40 {
                for count in 1..12 {
                    assert_partition(len, count);
                }
            }
            let items: Vec<usize> = (0..10).collect();
            assert_eq!(of(&items, 1, 4), [&1, &5, &9]);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod signals {
    mod tests {
        use crate::harness::hang::{Capped, CappedChild};
        use crate::harness::signals::*;
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
        use std::process::Command;
        use std::time::{Duration, Instant};

        /// Set in the process the test below starts with signals ignored.
        const IGNORING: &str = "BURI_TEST_STARTED_IGNORING_SIGNALS";

        /// What a background job (`SIGINT`, `SIGQUIT`) and `nohup` (`SIGHUP`)
        /// start a process ignoring.
        const IGNORED: [i32; 3] = [SIGINT, SIGQUIT, SIGHUP];

        /// A test process started with signals ignored, as a background job or
        /// `nohup` starts one, still ends a child it sends one of them to.
        #[test]
        fn a_suite_started_ignoring_signals_still_ends_what_it_signals() {
            if std::env::var_os(IGNORING).is_some() {
                for sig in IGNORED {
                    let mut child = Command::new("sleep")
                        .arg("60")
                        .spawn()
                        .expect("`sleep` is on PATH");
                    let pid = i32::try_from(child.id()).expect("a pid fits an i32");
                    // SAFETY: an ordinary `kill` on the child just started.
                    unsafe { kill(pid, sig) };
                    let deadline = Instant::now() + Duration::from_secs(20);
                    let status = loop {
                        if let Some(status) = child.try_wait().expect("the child can be waited on")
                        {
                            break status;
                        }
                        if Instant::now() > deadline {
                            child.kill().ok();
                            child.capped_wait().ok();
                            panic!("the child ignored signal {sig}");
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    };
                    assert_eq!(status.signal(), Some(sig), "the child ended {status}");
                }
                return;
            }
            let this = module_path!().split_once("::").map_or("", |(_, rest)| rest);
            let mut command =
                Command::new(std::env::current_exe().expect("this binary has a path"));
            command
                .args([
                    "--exact",
                    &format!("{this}::a_suite_started_ignoring_signals_still_ends_what_it_signals"),
                ])
                .env(IGNORING, "1");
            // SAFETY: `signal` is async-signal-safe, which is all a `pre_exec` closure may call.
            unsafe {
                command.pre_exec(|| {
                    for sig in IGNORED {
                        signal(sig, SIG_IGN);
                    }
                    Ok(())
                });
            }
            let out = command.capped_output().expect("this binary runs again");
            assert!(
                out.status.success(),
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

mod websocket {
    use crate::harness::websocket::*;

    /// The worked example RFC 6455 §1.3 prints, which is what says the forty lines
    /// above are SHA-1 and not something that agrees with itself.
    ///
    /// A handshake this server signed would be accepted by a client that made the
    /// same mistake, so the check has to come from outside this repository — and
    /// the specification's own key and answer are exactly that.
    #[test]
    fn the_accept_key_is_the_one_rfc_6455_works_through() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        // And SHA-1's own two published vectors, so a key that happened to work is
        // not the only evidence the hash is right.
        assert_eq!(
            base64(&sha1(b"abc")),
            "qZk+NkcGgWq6PiVxeFDCbJzQ2J0=",
            "SHA-1 of `abc` is a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            base64(&sha1(b"")),
            "2jmj7l5rSw0yVb/vlWAYkK/YBwk=",
            "SHA-1 of the empty message is da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
    }
}

mod stencil_host {
    use crate::stencil_host::*;
    use buri::compiler::backend::stencil::AVAILABLE;

    /// The sentence and the flag are one question, and a skip that printed
    /// nothing would be the silent pass the suites are guarding against.
    #[test]
    fn the_unavailable_reason_is_present_exactly_when_the_backend_is_not() {
        assert_eq!(AVAILABLE, unavailable_reason().is_none());
        if let Some(why) = unavailable_reason() {
            assert!(!why.is_empty());
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod refused_port {
    mod tests {
        /// None of the sockets holding a refused port is handed to the processes
        /// other tests start.
        #[test]
        fn its_sockets_are_close_on_exec() {
            use std::os::fd::AsRawFd as _;
            unsafe extern "C" {
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
            }
            const F_GETFD: i32 = 1;
            const FD_CLOEXEC: i32 = 1;
            let held = crate::refused_port::RefusedPort::hold();
            let (listener, client, server) = &held._held;
            for fd in [listener.as_raw_fd(), client.as_raw_fd(), server.as_raw_fd()] {
                // SAFETY: `fcntl` only reads the descriptor's flags.
                let flags = unsafe { fcntl(fd, F_GETFD) };
                assert_eq!(flags & FD_CLOEXEC, FD_CLOEXEC, "descriptor {fd}");
            }
        }
    }
}

mod web_pages {
    mod tests {
        use crate::harness::web_pages::*;

        #[test]
        fn a_test_block_becomes_a_block_of_main() {
            let page = page_of(
                r#"// One test.
from "platform/effect" import { Allocator, Ui };
from "platform/effect/testing" import { alloc, headless, snapshot };
from "core/testing/assert" import * as assert;

fn helper(): Str { "a; b { c" }

test "a ; test { with braces" {
    let ctx = context { Allocator: alloc(), Ui: headless() };
    // a comment; with a semicolon
    assert.containsText(ui.describe(ctx, helper(), .Hover), "x;${"}"}");
    snapshot(ctx, "one", tree(ctx), .Hover, []);
}

test "no picture" {
    assert.isTrue(true);
}
"#,
            )
            .unwrap();
            assert_eq!(page.snapshots, 1);
            assert_eq!(
                page.source,
                r#"from "web" import { WebHost };
// One test.
from "platform/effect" import { Allocator, Ui };
from "//buri_web/snapshot" import { snapshot };
from "//buri_web/assert" import * as assert;

fn helper(): Str { "a; b { c" }



export fn main(host: WebHost): Result<(), Str> {
    let _ = {
    let ctx = context { Allocator: host.alloc, Ui: host.ui };
    // a comment; with a semicolon
    let _ = assert.containsText(ui.describe(ctx, helper(), .Hover), "x;${"}"}");
    let _ = snapshot(ctx, "one", tree(ctx), .Hover, []);
    ()
    };
    .Ok(())
}
"#
            );
        }

        #[test]
        fn a_source_without_a_snapshot_is_no_page() {
            assert!(page_of("test \"t\" {\n    assert.isTrue(true);\n}\n").is_none());
        }

        #[test]
        fn an_address_becomes_the_host_location() {
            let testing = ["address".to_string(), "headless".to_string()];
            assert_eq!(
                block("\n    let l = address(headless(), \"/\");\n", &testing),
                "\n    let l = host.location;\n"
            );
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod pty {
    mod pty_tests {
        use crate::harness::pty::*;
        use std::os::fd::AsRawFd as _;

        /// Neither side of a pseudo-terminal is handed to the processes other
        /// tests start.
        #[test]
        fn both_sides_close_on_exec() {
            unsafe extern "C" {
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
            }
            const F_GETFD: i32 = 1;
            const FD_CLOEXEC: i32 = 1;
            let (main, name) = open();
            let side = side(&name);
            for file in [&main, &side] {
                // SAFETY: `fcntl` only reads the descriptor's flags.
                let flags = unsafe { fcntl(file.as_raw_fd(), F_GETFD) };
                assert_eq!(flags & FD_CLOEXEC, FD_CLOEXEC);
            }
        }
    }
}

mod counted {
    mod counted_tests {
        use crate::harness::counted::*;
        use crate::harness::hang::Bounds;
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        /// **A counted program that never exits fails its test by name.** The
        /// wait had no cap, so a hang here ran until the runner died, with no log
        /// naming anything. The cap is 200 ms here.
        #[test]
        fn a_counted_program_that_never_exits_fails_naming_it() {
            let child = std::process::Command::new("sleep")
                .arg("600")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("`sleep` is on PATH");
            let id = child.id();
            let start = Instant::now();
            let bounds = Bounds::idle(Duration::from_millis(200));
            let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                counted_output_within(child, bounds)
            }));
            let waited = start.elapsed();

            let panic = fired.expect_err("a program that sleeps for ten minutes outlives the cap");
            let said = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("");
            assert!(
                said.contains("the hang cap fired") && said.contains("sleep"),
                "the cap fired and did not name the program: {said:?}"
            );
            assert!(
                said.contains("a_counted_program_that_never_exits_fails_naming_it"),
                "the cap fired and did not name the test: {said:?}"
            );
            assert!(
                waited < Duration::from_secs(300),
                "a 200 ms cap took {waited:?} to fire"
            );
            let alive = std::process::Command::new("kill")
                .args(["-0", &id.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("`kill` is on PATH");
            assert!(
                !alive.success(),
                "the cap fired and left process {id} running"
            );
        }
    }
}

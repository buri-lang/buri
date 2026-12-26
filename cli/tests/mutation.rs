//! End-to-end tests for opt-in named mutation testing (`buri test --mutations=<manifest>`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "integration test harness"
)]

use buri::json::{self, Value};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "buri-mutation-e2e-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let me = Self { root };
        me.write("REPO.buri", "");
        me
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap()
    }

    fn buri(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("spawn buri")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const COUNTER_LIB: &str = r#"export struct Counter {
    export value: Int,
    export max: Int,
}

export fn step(c: Counter): Counter {
    let next = if (c.value < c.max) {
        c.value + 1
    } else {
        c.max
    };
    Counter { value: next, max: c.max }
}
"#;

const COUNTER_TESTS_FULL: &str = r#"from "//lib/counter" import { Counter, step };
from "core/testing/check" import * as check;

test "range invariant" {
    check.forAll(check.int(0, 11), fn(v) => {
        let c = Counter { value: v, max: 10 };
        let next = step(c);
        0 <= next.value && next.value <= c.max
    });
}

test "step invariant" {
    check.forAll(check.int(0, 11), fn(v) => {
        let c = Counter { value: v, max: 10 };
        let next = step(c);
        if (c.value < c.max) {
            next.value == c.value + 1
        } else {
            next.value == c.max
        }
    });
}
"#;

const COUNTER_TESTS_RANGE_ONLY: &str = r#"from "//lib/counter" import { Counter, step };
from "core/testing/check" import * as check;

test "range invariant" {
    check.forAll(check.int(0, 11), fn(v) => {
        let c = Counter { value: v, max: 10 };
        let next = step(c);
        0 <= next.value && next.value <= c.max
    });
}
"#;

const COUNTER_MANIFEST: &str = r#"{
  "timeout_secs": 30,
  "mutations": [
    {
      "name": "increment-past-max",
      "file": "lib/counter/lib.buri",
      "find": "if (c.value < c.max) {\n        c.value + 1\n    } else {\n        c.max\n    }",
      "replace": "c.value + 1",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "range invariant"
    },
    {
      "name": "skip-value",
      "file": "lib/counter/lib.buri",
      "find": "c.value + 1",
      "replace": "if (c.value + 2 <= c.max) { c.value + 2 } else { c.max }",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "step invariant"
    }
  ]
}
"#;

fn setup_counter(label: &str, test_src: &str) -> Scratch {
    let s = Scratch::new(label);
    s.write(
        "lib/counter/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/counter.buri\"]\n    }\n}\n",
    );
    s.write("lib/counter/lib.buri", COUNTER_LIB);
    s.write("lib/counter/test/counter.buri", test_src);
    s.write("mutations.json", COUNTER_MANIFEST);
    s
}

fn parse_json_output(out: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    json::parse(stdout.trim()).unwrap_or_else(|e| {
        panic!("expected valid JSON on stdout: {e}\nstdout:\n{stdout}\nstderr:\n{stderr}")
    })
}

#[test]
fn bounded_counter_mutations_detected_with_counterexamples_and_tree_untouched() {
    let s = setup_counter("counter-full", COUNTER_TESTS_FULL);
    let report_path = s.root.join("report/mutations.json");

    let out = s.buri(&[
        "test",
        "--mutations=mutations.json",
        "--format=json",
        &format!("--mutation-report={}", report_path.display()),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "expected exit 0 when all required mutations are detected\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(true)));
    assert_eq!(report.at("baseline.passed"), Some(&Value::Bool(true)));
    assert_eq!(report.at("summary.total"), Some(&Value::Int(2)));
    assert_eq!(report.at("summary.detected"), Some(&Value::Int(2)));
    assert_eq!(report.at("summary.survived"), Some(&Value::Int(0)));

    let mutations = report.get("mutations").and_then(Value::as_array).unwrap();
    assert_eq!(mutations.len(), 2);

    assert_eq!(
        mutations[0].get("name").and_then(Value::as_str),
        Some("increment-past-max")
    );
    assert_eq!(
        mutations[0].get("status").and_then(Value::as_str),
        Some("detected")
    );
    assert_eq!(
        mutations[0]
            .get("detecting_property")
            .and_then(Value::as_str),
        Some("range invariant")
    );
    let ev0 = mutations[0]
        .get("evidence")
        .and_then(Value::as_str)
        .unwrap();
    assert!(
        ev0.contains("Counterexample"),
        "expected counterexample in evidence:\n{ev0}"
    );

    assert_eq!(
        mutations[1].get("name").and_then(Value::as_str),
        Some("skip-value")
    );
    assert_eq!(
        mutations[1].get("status").and_then(Value::as_str),
        Some("detected")
    );
    assert_eq!(
        mutations[1]
            .get("detecting_property")
            .and_then(Value::as_str),
        Some("step invariant")
    );
    let ev1 = mutations[1]
        .get("evidence")
        .and_then(Value::as_str)
        .unwrap();
    assert!(
        ev1.contains("Counterexample"),
        "expected counterexample in evidence:\n{ev1}"
    );

    // `--mutation-report` wrote the exact same JSON.
    let file_json = std::fs::read_to_string(&report_path).unwrap();
    assert_eq!(json::parse(file_json.trim()).unwrap(), report);

    // Working tree was never mutated.
    assert_eq!(s.read("lib/counter/lib.buri"), COUNTER_LIB);
    assert!(
        !s.root.join(".buri").exists(),
        "working tree should stay clean"
    );
}

#[test]
fn bounded_counter_range_only_suite_reports_skip_value_as_survived() {
    let s = setup_counter("counter-range-only", COUNTER_TESTS_RANGE_ONLY);

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected exit 1 when a required mutation survives\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(false)));
    assert_eq!(report.at("baseline.passed"), Some(&Value::Bool(true)));
    assert_eq!(report.at("summary.detected"), Some(&Value::Int(1)));
    assert_eq!(report.at("summary.survived"), Some(&Value::Int(1)));

    let mutations = report.get("mutations").and_then(Value::as_array).unwrap();
    assert_eq!(
        mutations[0].get("status").and_then(Value::as_str),
        Some("detected")
    );
    assert_eq!(
        mutations[1].get("name").and_then(Value::as_str),
        Some("skip-value")
    );
    assert_eq!(
        mutations[1].get("status").and_then(Value::as_str),
        Some("survived")
    );
    assert_eq!(s.read("lib/counter/lib.buri"), COUNTER_LIB);
}

#[test]
fn baseline_failure_aborts_before_running_mutations() {
    let s = Scratch::new("baseline-fail");
    s.write(
        "lib/counter/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/counter.buri\"]\n    }\n}\n",
    );
    s.write("lib/counter/lib.buri", COUNTER_LIB);
    s.write(
        "lib/counter/test/counter.buri",
        r#"from "core/testing/assert" import * as assert;

test "broken baseline" {
    assert.equal(1, 2);
}
"#,
    );
    s.write("mutations.json", COUNTER_MANIFEST);

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(out.status.code(), Some(1));

    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(false)));
    assert_eq!(report.at("baseline.passed"), Some(&Value::Bool(false)));
    assert!(
        report
            .at("baseline.error")
            .and_then(Value::as_str)
            .is_some_and(|e| !e.is_empty()),
        "expected baseline error message"
    );
    let mutations = report.get("mutations").and_then(Value::as_array).unwrap();
    assert!(
        mutations.is_empty(),
        "mutations must not run when baseline fails"
    );
}

#[test]
fn verify_target_mutation_detected_and_survived_when_weakened() {
    let s = Scratch::new("verify-mutation");
    s.write("lib/v/BUILD.buri", "library {}\n");
    s.write(
        "lib/v/lib.buri",
        r#"export fn inc(v: Int, max: Int): Int
    requires (0 <= v && v <= max)
    ensures (0 <= return && return <= max)
{
    if (v < max) {
        v + 1
    } else {
        max
    }
}
"#,
    );
    s.write(
        "mutations.json",
        r#"{
  "mutations": [
    {
      "name": "drop-max-clamp",
      "file": "lib/v/lib.buri",
      "find": "if (v < max) {\n        v + 1\n    } else {\n        max\n    }",
      "replace": "v + 1",
      "kind": "verify",
      "target": "//lib/v",
      "expected": "postcondition (`ensures`) of `inc`"
    }
  ]
}
"#,
    );

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "expected verify mutation to be detected\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(true)));
    let m = &report.get("mutations").and_then(Value::as_array).unwrap()[0];
    assert_eq!(m.get("status").and_then(Value::as_str), Some("detected"));
    assert!(
        m.get("detecting_property")
            .and_then(Value::as_str)
            .is_some_and(|p| p.contains("postcondition")),
        "expected detecting_property to name postcondition: {m:?}"
    );
    assert!(
        m.get("evidence")
            .and_then(Value::as_str)
            .is_some_and(|e| !e.is_empty()),
        "expected failed proof obligation evidence"
    );

    // Now weaken the postcondition so the upper bound is no longer checked.
    s.write(
        "lib/v/lib.buri",
        r#"export fn inc(v: Int, max: Int): Int
    requires (0 <= v && v <= max)
    ensures (0 <= return)
{
    if (v < max) {
        v + 1
    } else {
        max
    }
}
"#,
    );
    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(out.status.code(), Some(1));
    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(false)));
    assert_eq!(report.at("summary.survived"), Some(&Value::Int(1)));
    let m = &report.get("mutations").and_then(Value::as_array).unwrap()[0];
    assert_eq!(m.get("status").and_then(Value::as_str), Some("survived"));
}

#[test]
fn invalid_edits_never_count_as_detected() {
    let s = setup_counter("invalid-edits", COUNTER_TESTS_FULL);
    s.write(
        "mutations.json",
        r#"{
  "mutations": [
    {
      "name": "syntax-error",
      "file": "lib/counter/lib.buri",
      "find": "c.value + 1",
      "replace": "c.value +",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "range invariant"
    },
    {
      "name": "missing-snippet",
      "file": "lib/counter/lib.buri",
      "find": "does_not_exist_anywhere",
      "replace": "0",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "range invariant"
    },
    {
      "name": "ambiguous-snippet",
      "file": "lib/counter/lib.buri",
      "find": "c.max",
      "replace": "99",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "range invariant"
    }
  ]
}
"#,
    );

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(out.status.code(), Some(1));

    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(false)));
    assert_eq!(report.at("summary.detected"), Some(&Value::Int(0)));
    assert_eq!(report.at("summary.invalid_edit"), Some(&Value::Int(3)));

    let mutations = report.get("mutations").and_then(Value::as_array).unwrap();
    for m in mutations {
        assert_eq!(
            m.get("status").and_then(Value::as_str),
            Some("invalid_edit"),
            "expected invalid_edit for {m:?}"
        );
    }
}

#[test]
fn unrelated_failure_never_counts_as_detected() {
    let s = Scratch::new("unrelated-failure");
    s.write(
        "lib/counter/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/counter.buri\"]\n    }\n}\n",
    );
    s.write(
        "lib/counter/lib.buri",
        r#"export fn helper(): Int {
    1
}

export fn clamp(v: Int, max: Int): Int {
    if (v < max) { v + 1 } else { max }
}
"#,
    );
    s.write(
        "lib/counter/test/counter.buri",
        r#"from "//lib/counter" import { clamp, helper };
from "core/testing/assert" import * as assert;
from "core/testing/check" import * as check;

test "range invariant" {
    check.forAll(check.int(0, 11), fn(v) => {
        let next = clamp(v, 10);
        0 <= next && next <= 10
    });
}

test "unrelated helper check" {
    assert.equal(helper(), 1);
}
"#,
    );
    s.write(
        "mutations.json",
        r#"{
  "mutations": [
    {
      "name": "break-unrelated-helper",
      "file": "lib/counter/lib.buri",
      "find": "export fn helper(): Int {\n    1\n}",
      "replace": "export fn helper(): Int {\n    2\n}",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "range invariant"
    }
  ]
}
"#,
    );

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(out.status.code(), Some(1));

    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(false)));
    assert_eq!(report.at("summary.detected"), Some(&Value::Int(0)));
    assert_eq!(report.at("summary.unrelated_failure"), Some(&Value::Int(1)));

    let m = &report.get("mutations").and_then(Value::as_array).unwrap()[0];
    assert_eq!(
        m.get("status").and_then(Value::as_str),
        Some("unrelated_failure")
    );
    assert!(
        m.get("detail")
            .and_then(Value::as_str)
            .is_some_and(|d| d.contains("unrelated helper check")),
        "expected detail to name the actual failing test: {m:?}"
    );
}

#[test]
fn timeout_mutation_is_classified_as_timeout_and_fails() {
    let s = Scratch::new("timeout");
    s.write(
        "lib/spin/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/spin.buri\"]\n    }\n}\n",
    );
    s.write(
        "lib/spin/lib.buri",
        r#"fn loopForever(n: Int): Int {
    loopForever(n + 1)
}

export fn next(v: Int): Int {
    let _ = loopForever;
    v + 1
}
"#,
    );
    s.write(
        "lib/spin/test/spin.buri",
        r#"from "//lib/spin" import { next };
from "core/testing/assert" import * as assert;

test "next increments" {
    assert.equal(next(1), 2);
}
"#,
    );
    s.write(
        "mutations.json",
        r#"{
  "mutations": [
    {
      "name": "infinite-loop",
      "file": "lib/spin/lib.buri",
      "find": "v + 1",
      "replace": "loopForever(v)",
      "kind": "test",
      "target": "//lib/spin",
      "expected": "next increments",
      "timeout_secs": 1
    }
  ]
}
"#,
    );

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(out.status.code(), Some(1));

    let report = parse_json_output(&out);
    assert_eq!(report.get("passed"), Some(&Value::Bool(false)));
    assert_eq!(report.at("summary.detected"), Some(&Value::Int(0)));
    assert_eq!(report.at("summary.timeout"), Some(&Value::Int(1)));

    let m = &report.get("mutations").and_then(Value::as_array).unwrap()[0];
    assert_eq!(m.get("status").and_then(Value::as_str), Some("timeout"));
}

#[test]
fn cli_flag_validation_and_invalid_manifests_exit_2() {
    let s = setup_counter("flag-and-manifest-errors", COUNTER_TESTS_FULL);

    // Unsupported format for mutation testing.
    let out = s.buri(&["test", "--mutations=mutations.json", "--format=markdown"]);
    assert_eq!(out.status.code(), Some(2));

    // `--watch` is exclusive with `--mutations` (and with `--force`).
    let out = s.buri(&["test", "--watch", "--mutations=mutations.json"]);
    assert_eq!(out.status.code(), Some(2));
    let out = s.buri(&["test", "--watch", "--force"]);
    assert_eq!(out.status.code(), Some(2));

    // `--mutation-report` and `--format` require `--mutations`.
    let out = s.buri(&["test", "--mutation-report=out.json"]);
    assert_eq!(out.status.code(), Some(2));
    let out = s.buri(&["test", "--format=json"]);
    assert_eq!(out.status.code(), Some(2));

    // Missing manifest file.
    let out = s.buri(&["test", "--mutations=does-not-exist.json"]);
    assert_eq!(out.status.code(), Some(2));

    // Unwritable `--mutation-report` path (existing directory).
    let out = s.buri(&[
        "test",
        "--mutations=mutations.json",
        "--format=json",
        "--mutation-report=lib/counter",
    ]);
    assert_eq!(out.status.code(), Some(2));

    // Invalid manifests covering all validation checks.
    let bad_manifests = [
        "[]",
        r#"{"timeout_secs": 0, "mutations": []}"#,
        r#"{"mutations": []}"#,
        r#"{"mutations": [123]}"#,
        r#"{"mutations": [{"name": "", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "expected": "x"}]}"#,
        r#"{"mutations": [
            {"name": "dup", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "expected": "x"},
            {"name": "dup", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "expected": "x"}
        ]}"#,
        r#"{"mutations": [{"name": "abs", "file": "/tmp/outside.buri", "find": "a", "replace": "b", "expected": "x"}]}"#,
        r#"{"mutations": [{"name": "rel", "file": "../outside.buri", "find": "a", "replace": "b", "expected": "x"}]}"#,
        r#"{"mutations": [{"name": "bad-kind", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "kind": "bogus", "expected": "x"}]}"#,
        r#"{"mutations": [{"name": "bad-timeout", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "timeout_secs": 0, "expected": "x"}]}"#,
        r#"{"mutations": [{"name": "empty-exp-arr", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "expected": []}]}"#,
        r#"{"mutations": [{"name": "empty-exp-str", "file": "lib/counter/lib.buri", "find": "a", "replace": "b", "expected": ""}]}"#,
    ];

    for (i, body) in bad_manifests.iter().enumerate() {
        let name = format!("bad-{i}.json");
        s.write(&name, body);
        let out = s.buri(&["test", &format!("--mutations={name}")]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for bad manifest #{i}: {body}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn human_report_optional_mutations_target_fallbacks_and_flags() {
    let s = Scratch::new("human-and-fallbacks");
    s.write(
        "lib/counter/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/counter.buri\"]\n    }\n}\n",
    );
    s.write("lib/counter/lib.buri", COUNTER_LIB);
    s.write(
        "lib/counter/test/counter.buri",
        r#"from "//lib/counter" import { Counter, step };
from "core/testing/check" import * as check;

test "range \"invariant\"" {
    check.forAll(check.int(0, 11), fn(v) => {
        let c = Counter { value: v, max: 10 };
        let next = step(c);
        0 <= next.value && next.value <= c.max
    });
}
"#,
    );

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("lib/counter/lib.buri", s.root.join("ignored-link.buri"))
            .unwrap();
    }

    // Top-level `targets`, optional surviving mutation, bare `--mutation-report`, human output,
    // `--output=native`, `--release`.
    s.write(
        "manifest-human.json",
        r#"{
  "targets": ["//lib/counter"],
  "mutations": [
    {
      "name": "increment-past-max",
      "file": "lib/counter/lib.buri",
      "find": "if (c.value < c.max) {\n        c.value + 1\n    } else {\n        c.max\n    }",
      "replace": "c.value + 1",
      "expected": "range \"invariant\""
    },
    {
      "name": "optional-skip",
      "file": "lib/counter/lib.buri",
      "find": "c.value + 1",
      "replace": "if (c.value + 2 <= c.max) { c.value + 2 } else { c.max }",
      "expected": "step invariant",
      "required": false
    }
  ]
}
"#,
    );

    let out = s.buri(&[
        "test",
        "--mutations=manifest-human.json",
        "--mutation-report=report.json",
        "--output=js",
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "expected exit 0 when only an optional mutation survives\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("increment-past-max  detected"));
    assert!(stdout.contains("optional-skip  survived [optional]"));
    assert!(s.root.join("report.json").exists());

    // CLI positional target fallback when manifest specifies no target.
    s.write(
        "manifest-cli-target.json",
        r#"{
  "mutations": [
    {
      "name": "increment-past-max",
      "file": "lib/counter/lib.buri",
      "find": "if (c.value < c.max) {\n        c.value + 1\n    } else {\n        c.max\n    }",
      "replace": "c.value + 1",
      "expected": "range \"invariant\""
    }
  ]
}
"#,
    );
    let out = s.buri(&[
        "test",
        "--mutations=manifest-cli-target.json",
        "//lib/counter",
    ]);
    assert!(
        out.status.success(),
        "expected CLI target fallback to pass\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Human report on baseline failure.
    s.write(
        "lib/counter/test/counter.buri",
        r#"from "core/testing/assert" import * as assert;

test "broken" {
    assert.equal(1, 2);
}
"#,
    );
    let out = s.buri(&[
        "test",
        "--mutations=manifest-cli-target.json",
        "//lib/counter",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("baseline  FAILED"));
}

#[test]
fn verify_invalid_edit_unrelated_and_location_or_note_matching() {
    let s = Scratch::new("verify-extra");
    s.write("lib/v/BUILD.buri", "library {}\n");
    s.write(
        "lib/v/lib.buri",
        r#"export fn inc(v: Int, max: Int): Int
    requires (0 <= v && v <= max)
    ensures (0 <= return && return <= max)
{
    if (v < max) {
        v + 1
    } else {
        max
    }
}
"#,
    );
    s.write(
        "mutations.json",
        r#"{
  "mutations": [
    {
      "name": "verify-syntax-error",
      "file": "lib/v/lib.buri",
      "find": "v + 1",
      "replace": "v +",
      "kind": "verify",
      "target": "//lib/v",
      "expected": "postcondition"
    },
    {
      "name": "verify-unrelated-obligation",
      "file": "lib/v/lib.buri",
      "find": "if (v < max) {\n        v + 1\n    } else {\n        max\n    }",
      "replace": "v + 1",
      "kind": "verify",
      "target": "//lib/v",
      "expected": "unrelated-obligation-name"
    },
    {
      "name": "verify-match-location-text",
      "file": "lib/v/lib.buri",
      "find": "if (v < max) {\n        v + 1\n    } else {\n        max\n    }",
      "replace": "v + 1",
      "kind": "verify",
      "target": "//lib/v",
      "expected": "ensures (0 <= return && return <= max)"
    }
  ]
}
"#,
    );

    let out = s.buri(&["test", "--mutations=mutations.json", "--format=json"]);
    assert_eq!(out.status.code(), Some(1));
    let report = parse_json_output(&out);
    let mutations = report.get("mutations").and_then(Value::as_array).unwrap();
    assert_eq!(
        mutations[0].get("status").and_then(Value::as_str),
        Some("invalid_edit")
    );
    assert_eq!(
        mutations[1].get("status").and_then(Value::as_str),
        Some("unrelated_failure")
    );
    assert_eq!(
        mutations[2].get("status").and_then(Value::as_str),
        Some("detected")
    );
}

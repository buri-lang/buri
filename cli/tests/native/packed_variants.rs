//! A recursive enum's variants with fields of mixed sizes: what they answer
//! on every backend, and how many bytes a node's block takes, counted by the
//! runtime.

use crate::shared::{heap_checked, probed, ran_command, ALLOC_PROBE};

/// A red-black tree's node, `Node(Color, Tree, Int, Bool, Tree)`, built as a
/// chain of `n` nodes and walked. `main nodes <n>` prints a checksum of every
/// field, kept to four digits so the run allocates the same text whatever `n`.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Color { Red, Black }

enum Tree {
  Leaf,
  Node(Color, Tree, Int, Bool, Tree),
}

fn chain(i: Int, n: Int): Tree {
  if (i >= n) {
    .Leaf
  } else {
    let color = if (i % 2 == 0) { Color.Red } else { Color.Black };
    .Node(color, chain(i + 1, n), i, i % 3 == 0, .Leaf)
  }
}

fn walk(t: Tree): Int {
  match (t) {
    .Leaf => 1,
    .Node(c, l, k, b, r) => {
      let shade = match (c) {
        .Red => 1,
        .Black => 2,
      };
      let flag = if (b) { 5 } else { 0 };
      (walk(l) + k * shade + flag + walk(r)) % 9000
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = 1000 + walk(chain(0, n));
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// [`PROGRAM`]'s answer for `n` nodes.
fn answer(n: i64) -> String {
    let mut acc = 1;
    for i in (0..n).rev() {
        let shade = if i % 2 == 0 { 1 } else { 2 };
        let flag = if i % 3 == 0 { 5 } else { 0 };
        acc = (acc + i * shade + flag + 1) % 9000;
    }
    format!("{}\n", 1000 + acc)
}

/// [`ALLOC_PROBE`], plus a line with every byte the run allocated.
fn bytes_probe() -> String {
    format!(
        "{ALLOC_PROBE}
__attribute__((destructor)) static void buri_bytes_probe(void) {{
  Stats s; buri_rt_heap_stats(&s);
  fprintf(stderr, \"bytes=%llu\\n\", (unsigned long long)s.total_bytes);
}}
"
    )
}

/// The `bytes=` line a [`bytes_probe`]-linked run printed.
fn bytes(stderr: &str) -> u64 {
    stderr
        .lines()
        .find_map(|l| l.strip_prefix("bytes="))
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"))
        .trim()
        .parse()
        .unwrap()
}

/// **A red-black tree's node is 32 bytes, on every native backend**, as C's
/// `{color, flag, key, left, right}` is. The tag, the `Color` and the `Bool`
/// share the first word, and the two children and the key take one word
/// each. Laid out in declaration order the node was 48 bytes. The root is
/// held inline and every other node in a box, so 1,001 nodes against one is
/// a thousand node payloads, read through the runtime's own byte count, and
/// every run is under the heap check.
#[test]
fn a_red_black_node_packs_its_small_fields_beside_the_tag() {
    let probe = bytes_probe();
    for (backend, build) in crate::e2e::probed_builds(&probe) {
        let binary = build("packed-node", PROGRAM);
        let run = |count: &str| {
            let mut cmd = std::process::Command::new(&binary);
            cmd.args(["nodes", count]);
            ran_command(heap_checked(&mut cmd))
        };
        let (none, many) = (run("0001"), run("1001"));
        for (r, n) in [(&none, 1), (&many, 1001)] {
            assert_eq!(r.status, 0, "{backend} {n}: {}", r.stderr);
            assert_eq!(r.stdout, answer(n), "{backend} {n}");
            assert_eq!(probed(&r.stderr).1, 0, "{backend} {n}: blocks live at exit");
        }
        let grew = bytes(&many.stderr) - bytes(&none.stderr);
        assert_eq!(
            grew,
            1000 * 32,
            "{backend}: a thousand nodes took {grew} bytes, where 32 a node is 32000"
        );
    }
}

const PRELUDE: &str = r#"from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

enum Color { Red, Black }

derive Equal, Show for Span;
struct Span {
    lo: Char,
    hi: Char,
}

derive Equal, Show for Shape;
enum Shape {
    End,
    Mixed(Shape, U8, Float, Bool, Char, Str, Shape),
    Small(Bool, Shape, U8),
    Wide(Int, Shape),
    Text(Str, Bool, Shape),
    Ranged(Span, Shape, Bool),
}

derive Equal for Expr;
enum Expr {
    Lit(Bool, Int),
    Let(Char, Expr, Body),
}

derive Equal for Body;
struct Body {
    flag: Bool,
    inner: Expr,
}

fn depth(s: Shape): Int {
    match (s) {
        .End => 0,
        .Mixed(a, _, _, _, _, _, b) => 1 + depth(a) + depth(b),
        .Small(_, inner, _) => 1 + depth(inner),
        .Wide(_, inner) => 1 + depth(inner),
        .Text(_, _, inner) => 1 + depth(inner),
        .Ranged(_, inner, _) => 1 + depth(inner),
    }
}

fn sum(s: Shape): Int {
    match (s) {
        .End => 0,
        .Mixed(a, small, f, b, c, text, z) => {
            let flag = if (b) { 1 } else { 0 };
            let byte = if (small == 200) { 20 } else { 0 };
            let float = if (f == 2.5) { 30 } else { 0 };
            let char = if (c == 'z') { 40 } else { 0 };
            sum(a) + byte + float + flag + char + text.length() + sum(z)
        },
        .Small(b, inner, small) => {
            let flag = if (b) { 100 } else { 0 };
            let byte = if (small == 9) { 9 } else { 0 };
            flag + byte + sum(inner)
        },
        .Wide(k, inner) => k + sum(inner),
        .Text(text, b, inner) => {
            let flag = if (b) { 1000 } else { 0 };
            text.length() + flag + sum(inner)
        },
        .Ranged(span, inner, b) => {
            let lo = if (span.lo == 'a') { 1 } else { 0 };
            let hi = if (span.hi == 'z') { 2 } else { 0 };
            let flag = if (b) { 4 } else { 0 };
            lo + hi + flag + sum(inner)
        },
    }
}

fn eval(e: Expr): Int {
    match (e) {
        .Lit(b, k) => if (b) { k } else { 0 - k },
        .Let(c, value, body) => {
            let flag = if (body.flag) { 1 } else { 0 };
            let char = if (c == 'a') { 97 } else { 0 };
            char + eval(value) + eval(body.inner) + flag
        },
    }
}

fn shape(): Shape {
    .Mixed(.Small(true, .Wide(7, .End), 9), 200, 2.5, true, 'z', "hello", .Text("ab", false, .End))
}
"#;

/// **Every field of a packed variant reads back as written**, on JavaScript
/// and on every native backend: matched, compared, shown, held in a list and
/// in an `Option`, and through a struct that closes a recursion. A field too
/// wide for what is left of the tag's word starts the next word.
#[test]
fn every_field_of_a_packed_variant_reads_back_on_every_backend() {
    let test = r#"
test "each field reads back" {
    assert.equal(depth(shape()), 4);
    assert.equal(sum(shape()), 9 + 100 + 7 + 20 + 30 + 1 + 40 + 5 + 2);
}

test "equality compares every field" {
    assert.equal(shape(), shape());
    assert.isFalse(shape() == .Mixed(.Small(true, .Wide(7, .End), 9), 200, 2.5, false, 'z', "hello", .Text("ab", false, .End)));
    assert.isFalse(shape() == .Mixed(.Small(true, .Wide(7, .End), 9), 201, 2.5, true, 'z', "hello", .Text("ab", false, .End)));
    assert.isFalse(shape() == .Mixed(.Small(true, .Wide(7, .End), 9), 200, 2.5, true, 'y', "hello", .Text("ab", false, .End)));
}

test "show prints every field" {
    let ctx = context { Allocator: alloc() };
    let s: Shape = .Small(false, .Text("q", true, .End), 3);
    assert.equal(s.show(ctx), ".Small(false, .Text(\"q\", true, .End), 3)");
}

test "a field too wide to sit beside the tag reads back" {
    let s: Shape = .Ranged(Span { lo: 'a', hi: 'z' }, .Wide(4, .End), true);
    assert.equal(sum(s), 1 + 2 + 4 + 4);
    assert.equal(depth(s), 2);
    assert.equal(s, .Ranged(Span { lo: 'a', hi: 'z' }, .Wide(4, .End), true));
    assert.isFalse(s == .Ranged(Span { lo: 'a', hi: 'y' }, .Wide(4, .End), true));
    assert.isFalse(s == .Ranged(Span { lo: 'a', hi: 'z' }, .Wide(4, .End), false));
}

test "a list and an option hold packed values" {
    let ctx = context { Allocator: alloc() };
    let xs: [Shape] = [shape(), .Small(false, .End, 9), .Wide(3, .End)];
    assert.equal(xs.map(ctx, fn(s) => sum(s)), [sum(shape()), 9, 3]);
    assert.equal(xs.get(1).map(fn(s) => depth(s)), .Some(1));
}

test "a struct closes the recursion" {
    let e: Expr = .Let('a', .Lit(false, 3), Body { flag: true, inner: .Lit(true, 10) });
    assert.equal(eval(e), 97 - 3 + 10 + 1);
    assert.equal(e, .Let('a', .Lit(false, 3), Body { flag: true, inner: .Lit(true, 10) }));
}
"#;
    crate::match_moves::passes_with("packed-reads", PRELUDE, test, 6);
}

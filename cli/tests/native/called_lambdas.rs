//! Lambdas a function binds and calls where it is written, natively, on every
//! native backend built in: what the calls answer under the heap check, and
//! what a lookup through two of them costs, counted rather than timed.

/// Two maps deep: a map of nodes, each with a map of groups. `memberOf`
/// finds a node and then one of its groups, through `Option.andThen` and
/// `Option.map` with a lambda each, and answers both. `main` takes a count of
/// lookups, and prints the sum of what each one found.
const LOOKUPS_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Member { name: Str, tags: [Str], founding: Int }

struct Node { home: Str, groups: OrderedMap<Int, Member>, life: Int, notes: [Str], label: Str }

struct Sim { nodes: OrderedMap<Int, Node>, seq: Int }

fn member<C: Allocator>(ctx: C, g: Int): Member {
  Member { name: str.fromInt(ctx, g).concat(ctx, "-m"), tags: [str.fromInt(ctx, g)], founding: g * 3 }
}

fn node<C: Allocator>(ctx: C, i: Int): Node {
  Node {
    home: str.fromInt(ctx, i),
    groups: orderedmap.of(ctx, list.range(ctx, 0, 4).mapCtx(ctx, fn(c, g) => (g, member(c, g)))),
    life: i,
    notes: [str.fromInt(ctx, i * 2)],
    label: "node",
  }
}

impl Sim {
  fn memberOf(self, at: Int, group: Int): Option<(Node, Member)> {
    self.nodes.get(at).andThen(fn(n) => n.groups.get(group).map(fn(m) => (n, m)))
  }
}

fn sum(s: Sim, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let got = match (s.memberOf(i % 16, i % 6)) {
      .Some((up, m)) => up.life + m.founding + m.name.length(),
      .None => 1,
    };
    sum(s, i + 1, n, acc + got)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let nodes = orderedmap.of(ctx, list.range(ctx, 0, 8).mapCtx(ctx, fn(c, i) => (i, node(c, i))));
  io.println(ctx, "${sum(Sim { nodes: nodes, seq: 0 }, 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`LOOKUPS_SOURCE`] prints for a count of `n`.
fn answer(n: u64) -> String {
    let got = |i: u64| {
        let (at, group) = (i % 16, i % 6);
        if at < 8 && group < 4 {
            at + group * 3 + format!("{group}-m").len() as u64
        } else {
            1
        }
    };
    format!("{}\n", (0..n).map(got).sum::<u64>())
}

/// The two counts of lookups the cost is measured between.
const LOOKUPS: (u64, u64) = (1000, 101_000);

/// Per backend, the instructions a lookup costs at most. The release
/// backend measured 213.6 and the dev one 372.1 when each lambda was a
/// function of its own, and 177.7 and 346.8 without. Each bound sits about
/// halfway.
fn bound(backend: &str) -> f64 {
    if backend == "llvm" {
        195.0
    } else {
        360.0
    }
}

/// **A lambda called once where it is bound costs no call.** `memberOf`'s
/// two lambdas are each bound by the `Option` method copied into it, and
/// called once there. Each runs where it is called, as if written there, so
/// a lookup makes no call to either and copies no record across one.
#[test]
fn a_lambda_called_once_where_it_is_bound_costs_no_call() {
    let (fewer, more) = LOOKUPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("called-lambdas", LOOKUPS_SOURCE);
        let n = crate::collection_costs::steps_cost(backend, &binary, LOOKUPS, answer);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a lookup");
        let most = bound(backend);
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a lookup, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Lambdas bound by name and called in each way a body can call one: once,
/// twice, from inside another lambda, as a list's step, with a `?` in its
/// body, and with a counted value it captures and answers. `main` takes a
/// number and prints one line per way.
const SHAPES_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Rec { name: Str, n: Int }

fn once<C: Allocator>(ctx: C, k: Int): Str {
  let label = str.fromInt(ctx, k).concat(ctx, "-once");
  let f = fn(r: Rec) => (Rec { ..r, n: r.n + k }, label);
  let (got, l) = f(Rec { name: "a", n: 1 });
  got.name.concat(ctx, l).concat(ctx, str.fromInt(ctx, got.n))
}

fn twice<C: Allocator>(ctx: C, k: Int): Str {
  let label = str.fromInt(ctx, k);
  let f = fn(x: Int) => (label, x);
  let (a, x) = f(1);
  let (b, y) = f(2);
  a.concat(ctx, str.fromInt(ctx, x)).concat(ctx, b).concat(ctx, str.fromInt(ctx, y))
}

fn nested<C: Allocator>(ctx: C, k: Int): Str {
  let label = str.fromInt(ctx, k);
  let f = fn(x: Int) => x + label.length();
  list.range(ctx, 0, 3).map(ctx, fn(x) => f(x)).mapCtx(ctx, fn(c, x) => str.fromInt(c, x)).join(ctx, ",")
}

fn stepped<C: Allocator>(ctx: C, k: Int): Str {
  let f = fn(x: Int) => x * k;
  list.range(ctx, 0, 3).map(ctx, f).mapCtx(ctx, fn(c, x) => str.fromInt(c, x)).join(ctx, ",")
}

fn tried<C: Allocator>(ctx: C, s: Str): Str {
  let f = fn(t: Str): Result<Int, Str> => {
    let n = t.toInt().okOr("not a number")?;
    .Ok(n + 1)
  };
  match (f(s)) { .Ok(n) => str.fromInt(ctx, n), .Err(e) => e }
}

fn kept<C: Allocator>(ctx: C, k: Int): Str {
  let r = Rec { name: str.fromInt(ctx, k).concat(ctx, "-kept"), n: k };
  let f = fn(x: Int) => (r, x);
  let (got, x) = f(k + 1);
  got.name.concat(ctx, str.fromInt(ctx, got.n + x))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let arg = env.arguments(ctx).first().withDefault("x");
  let k = arg.toInt().withDefault(0);
  let lines = [once(ctx, k), twice(ctx, k), nested(ctx, k), stepped(ctx, k), tried(ctx, arg), kept(ctx, k)];
  io.println(ctx, lines.join(ctx, "\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES_SOURCE`] prints for `arg`.
fn shapes_answer(arg: &str) -> String {
    let k: i64 = arg.parse().unwrap_or(0);
    let digits = k.to_string().len() as i64;
    let nested: Vec<String> = (0..3).map(|x| (x + digits).to_string()).collect();
    let stepped: Vec<String> = (0..3).map(|x| (x * k).to_string()).collect();
    let tried = match arg.parse::<i64>() {
        Ok(n) => (n + 1).to_string(),
        Err(_) => "not a number".to_string(),
    };
    format!(
        "a{k}-once{}\n{k}1{k}2\n{}\n{}\n{tried}\n{k}-kept{}\n",
        1 + k,
        nested.join(","),
        stepped.join(","),
        2 * k + 1,
    )
}

/// **A lambda called by name answers the same however it is called.** Once
/// where it is bound, twice, from inside another lambda, as a list's step,
/// with a `?` that leaves only the lambda, and answering a record it
/// captured. Under the heap check, on every native backend built in.
#[test]
fn a_lambda_called_by_name_answers_the_same_however_it_is_called() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("called-lambda-shapes", SHAPES_SOURCE);
        for arg in ["0", "7", "123", "x"] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(arg),
            ));
            assert_eq!(ran.status, 0, "{backend} {arg}: {}", ran.stderr);
            assert_eq!(ran.stdout, shapes_answer(arg), "{backend} {arg}");
        }
    }
}

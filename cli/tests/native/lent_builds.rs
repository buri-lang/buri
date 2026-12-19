//! Functions that answer a value they build from parts of a borrowed
//! argument, natively, on every native backend built in: what their callers
//! read under the heap check, and what a lookup through one costs, counted
//! rather than timed.

/// A map of nodes, each with a map of groups and several counted fields.
/// `memberOf` finds a node, then one of its groups, and answers both in a
/// tuple. `main` takes a count of lookups and prints the sum of what each
/// one found, after what four other lookups found.
const LOOKUPS_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Member { name: Str, tags: [Str], alias: Str, founding: Int }

struct Node {
  home: Str,
  groups: OrderedMap<Int, Member>,
  life: Int,
  notes: [Str],
  label: Str,
  owner: Str,
  log: [Int],
}

struct Sim { nodes: OrderedMap<Int, Node>, seq: Int }

fn member<C: Allocator>(ctx: C, g: Int): Member {
  Member {
    name: str.fromInt(ctx, g).concat(ctx, "-m"),
    tags: [str.fromInt(ctx, g)],
    alias: str.fromInt(ctx, g * 7),
    founding: g * 3,
  }
}

fn node<C: Allocator>(ctx: C, i: Int): Node {
  Node {
    home: str.fromInt(ctx, i),
    groups: orderedmap.of(ctx, list.range(ctx, 0, 4).mapCtx(ctx, fn(c, g) => (g, member(c, g)))),
    life: i,
    notes: [str.fromInt(ctx, i * 2)],
    label: "node",
    owner: str.fromInt(ctx, i * 5),
    log: [i],
  }
}

impl Sim {
  fn memberOf(self, at: Int, group: Int): Option<(Node, Member)> {
    match (self.nodes.get(at)) {
      .Some(n) => match (n.groups.get(group)) {
        .Some(m) => .Some((n, m)),
        .None => .None,
      },
      .None => .None,
    }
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

fn homes(s: Sim): Int {
  let a = match (s.memberOf(1, 1)) { .Some((up, _)) => up.home.length(), .None => 0 };
  let b = match (s.memberOf(2, 1)) { .Some((up, _)) => up.owner.length(), .None => 0 };
  let c = match (s.memberOf(3, 2)) { .Some((_, m)) => m.alias.length(), .None => 0 };
  let d = match (s.memberOf(9, 2)) { .Some((_, m)) => m.tags.length(), .None => 0 };
  a + b + c + d
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let nodes = orderedmap.of(ctx, list.range(ctx, 0, 8).mapCtx(ctx, fn(c, i) => (i, node(c, i))));
  let s = Sim { nodes: nodes, seq: 0 };
  io.println(ctx, "${homes(s)} ${sum(s, 0, n, 0)}").mapErr(fn(_e) => "stdout")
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
    format!("5 {}\n", (0..n).map(got).sum::<u64>())
}

/// The two counts of lookups the cost is measured between.
const LOOKUPS: (u64, u64) = (1000, 101_000);

/// Per backend, the instructions a lookup costs at most. The release
/// backend measured 333.2 and the dev one 396.3 when `memberOf` took a count
/// of each part it answered, and 153.9 and 316.7 without. Each bound sits
/// about halfway.
fn bound(backend: &str) -> f64 {
    if backend == "llvm" {
        245.0
    } else {
        357.0
    }
}

/// **A tuple built from borrowed parts takes no counts.** `memberOf` answers
/// a node and one of its groups, both read out of `self`. The caller only
/// reads them while the map is alive, so a lookup counts no reference of
/// either and releases none.
#[test]
fn a_tuple_built_from_borrowed_parts_takes_no_counts() {
    let (fewer, more) = LOOKUPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("lent-builds", LOOKUPS_SOURCE);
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

/// A map of nodes, each with a map of groups, and functions that answer
/// values built from what they find in it: a tuple, a struct, a tuple with a
/// string made on the spot, and a tuple from a recursive search. Their
/// callers read the answers from a map built on the spot, keep them in a
/// list after the map is gone, and return a part of one. `main` takes a
/// number and prints one line per caller.
const SHAPES_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Member { name: Str, tags: [Str], founding: Int }

struct Node { home: Str, groups: OrderedMap<Int, Member>, life: Int }

struct Entry { node: Node, label: Str }

struct Sim { nodes: OrderedMap<Int, Node>, label: Str }

fn member<C: Allocator>(ctx: C, g: Int): Member {
  Member { name: str.fromInt(ctx, g).concat(ctx, "-m"), tags: [str.fromInt(ctx, g)], founding: g * 3 }
}

fn node<C: Allocator>(ctx: C, i: Int): Node {
  Node {
    home: str.fromInt(ctx, i),
    groups: orderedmap.of(ctx, list.range(ctx, 0, 4).mapCtx(ctx, fn(c, g) => (g, member(c, g)))),
    life: i,
  }
}

fn sim<C: Allocator>(ctx: C, k: Int): Sim {
  Sim {
    nodes: orderedmap.of(ctx, list.range(ctx, 0, 4).mapCtx(ctx, fn(c, i) => (i + k, node(c, i + k)))),
    label: str.fromInt(ctx, k).concat(ctx, "-sim"),
  }
}

impl Sim {
  fn memberOf(self, at: Int, group: Int): Option<(Node, Member)> {
    match (self.nodes.get(at)) {
      .Some(n) => match (n.groups.get(group)) {
        .Some(m) => .Some((n, m)),
        .None => .None,
      },
      .None => .None,
    }
  }

  fn pairOf(self, at: Int, group: Int): Option<(Node, Member)> {
    self.nodes.get(at).andThen(fn(n) => n.groups.get(group).map(fn(m) => (n, m)))
  }

  fn entryOf(self, at: Int): Option<Entry> {
    match (self.nodes.get(at)) {
      .Some(n) => .Some(Entry { node: n, label: self.label }),
      .None => .None,
    }
  }

  fn tagged<C: Allocator>(self, ctx: C, at: Int): Option<(Node, Str)> {
    match (self.nodes.get(at)) {
      .Some(n) => .Some((n, n.home.concat(ctx, "!"))),
      .None => .None,
    }
  }
}

fn firstFrom(s: Sim, at: Int, stop: Int): Option<(Node, Int)> {
  if (at >= stop) { .None } else {
    match (s.nodes.get(at)) {
      .Some(n) => .Some((n, at)),
      .None => firstFrom(s, at + 1, stop),
    }
  }
}

fn show<C: Allocator>(ctx: C, got: Option<(Node, Member)>): Str {
  match (got) {
    .Some((n, m)) => n.home.concat(ctx, "/").concat(ctx, m.name),
    .None => "none",
  }
}

fn showTagged<C: Allocator>(ctx: C, got: Option<(Node, Str)>): Str {
  match (got) {
    .Some((n, t)) => n.home.concat(ctx, "+").concat(ctx, t),
    .None => "none",
  }
}

fn showEntry<C: Allocator>(ctx: C, got: Option<Entry>): Str {
  match (got) {
    .Some(e) => e.label.concat(ctx, ":").concat(ctx, e.node.home),
    .None => "none",
  }
}

fn fromTemporary<C: Allocator>(ctx: C, k: Int): Str {
  show(ctx, sim(ctx, k).memberOf(k + 1, 2))
}

fn keep<C: Allocator>(ctx: C, k: Int): [Option<(Node, Member)>] {
  let s = sim(ctx, k);
  [s.memberOf(k, 1), s.pairOf(k + 2, 3), s.memberOf(k + 9, 0)]
}

fn homeOf<C: Allocator>(ctx: C, k: Int): Str {
  let s = sim(ctx, k);
  match (s.memberOf(k + 3, 0)) {
    .Some((n, _)) => n.home,
    .None => "",
  }
}

fn found<C: Allocator>(ctx: C, s: Sim, k: Int): Str {
  match (firstFrom(s, k - 2, k + 3)) {
    .Some((n, at)) => n.home.concat(ctx, "@").concat(ctx, str.fromInt(ctx, at)),
    .None => "none",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  let s = sim(ctx, k);
  let lines = [
    fromTemporary(ctx, k),
    keep(ctx, k).mapCtx(ctx, fn(c, g) => show(c, g)).join(ctx, ","),
    homeOf(ctx, k),
    showTagged(ctx, s.tagged(ctx, k + 1)).concat(ctx, " ").concat(ctx, showTagged(ctx, s.tagged(ctx, k + 7))),
    found(ctx, s, k),
    showEntry(ctx, s.entryOf(k + 2)).concat(ctx, " ").concat(ctx, showEntry(ctx, s.entryOf(k - 1))),
  ];
  io.println(ctx, lines.join(ctx, "\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES_SOURCE`] prints for `k`.
fn shapes_answer(k: i64) -> String {
    let (a, b, c) = (k + 1, k + 2, k + 3);
    format!("{a}/2-m\n{k}/1-m,{b}/3-m,none\n{c}\n{a}+{a}! none\n{k}@{k}\n{k}-sim:{b} none\n")
}

/// **A value built from borrowed parts reads the same wherever it goes.**
/// Answered out of a map built for the call, kept in a list after the map is
/// gone, cut down to one part that outlives the map, built with a string made
/// on the spot, found by a recursive search, and built as a struct. Under the
/// heap check, on every native backend built in.
#[test]
fn a_value_built_from_borrowed_parts_reads_the_same_wherever_it_goes() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("lent-build-shapes", SHAPES_SOURCE);
        for k in [0, 7, 123] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(k.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(ran.stdout, shapes_answer(k), "{backend} {k}");
        }
    }
}

/// A map of slots, each with a list of reads and a list of values. `serve`
/// finds a slot through `Sim.slot`, a method that calls `get`, puts back a
/// copy that keeps only some of the reads, and then reads every read the slot
/// it found had, and its first value. `main` serves three slots and prints
/// the length of everything it read.
const READ_THROUGH_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Read { at: Int, note: Str }

struct Slot { id: Int, reads: [Read], values: [Str] }

struct Sim { slots: OrderedMap<Int, Slot>, now: Int }

impl Sim {
  fn slot(self, id: Int): Option<Slot> {
    self.slots.get(id)
  }

  fn withSlot<C: Allocator>(self, ctx: C, slot: Slot): Sim {
    Sim { ..self, slots: self.slots.insert(ctx, slot.id, slot) }
  }
}

fn serve<C: Allocator>(ctx: C, sim: Sim, id: Int): Sim {
  match (sim.slot(id)) {
    .None => sim,
    .Some(slot) => {
      let waiting = slot.reads.filter(ctx, fn(r) => r.at > 2);
      let answered = sim.withSlot(ctx, Slot { ..slot, reads: waiting });
      let notes = slot.reads.mapCtx(ctx, fn(c, r) => r.note.concat(c, slot.values.first().withDefault("")));
      Sim { ..answered, now: answered.now + notes.join(ctx, "").length() }
    }
  }
}

fn slotOf<C: Allocator>(ctx: C, k: Int, i: Int): Slot {
  Slot {
    id: i,
    reads: list.range(ctx, 0, 5).mapCtx(ctx, fn(c, j) => Read { at: j, note: str.fromInt(c, k * 100 + j) }),
    values: [str.fromInt(ctx, i)],
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  let sim = Sim { slots: orderedmap.of(ctx, list.range(ctx, 0, 3).mapCtx(ctx, fn(c, i) => (i, slotOf(c, k, i)))), now: 0 };
  let done = serve(ctx, serve(ctx, serve(ctx, sim, 0), 1), 0);
  io.println(ctx, str.fromInt(ctx, done.now)).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`READ_THROUGH_SOURCE`] prints for `k`: slot 0's five reads, slot
/// 1's five, then the two reads slot 0 kept, each note followed by one digit.
fn read_through_answer(k: i64) -> String {
    let note = |j: i64| (k * 100 + j).to_string().len() + 1;
    let total: usize = (0..5).chain(0..5).chain(3..5).map(note).sum();
    format!("{total}\n")
}

/// **What a method's lookup found outlives the record put in its place.**
/// `serve` reads a slot's old reads after it replaced the slot in the map it
/// found it in. Under the heap check, on every native backend built in.
#[test]
fn what_a_method_lookup_found_outlives_the_record_put_in_its_place() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("lent-build-read-through", READ_THROUGH_SOURCE);
        for k in [0, 3, 123] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(k.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(ran.stdout, read_through_answer(k), "{backend} {k}");
        }
    }
}

//! Functions held as values in a list, each called through the list: what
//! they answer, on JavaScript and on every native backend built in, when
//! what they captured is a few bytes wide or no bytes at all.

/// The captures run from nothing (`u`) and three flags to integers one to
/// four bytes wide, in sets of three to seven bytes.
const SOURCE: &str = r#"from "core/list" import * as list;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

fn steps(u: (), n: Int, a: Bool, b: Bool, c: Bool, d: U8, e: U16, f: U32): [fn(Int) => Int] {
    [
        fn(x: Int) => x + 1,
        fn(x: Int) => if (a && b || c) { x * 2 } else { x },
        fn(x: Int) => if (d > 3 || e > 9) { x + 3 } else { x - 1 },
        fn(x: Int) => if (f > 3 || d > 9) { x + 5 } else { x - 1 },
        fn(x: Int) => if (f > 9 || e > 3) { x + 6 } else { x - 1 },
        fn(x: Int) => if (f > 9 || e > 9 || d > 3) { x + 7 } else { x - 1 },
        fn(x: Int) => if (a) { x + n } else { x },
        fn(x: Int) => {
            let () = u;
            x + 2
        },
    ]
}

fn run(n: Int): Int {
    let fs = steps((), n, n > 0, n > 1, n > 2, 5, 7, 9);
    fs.fold(fn(acc, f) => f(acc), n)
}
"#;

/// What `run(n)` answers.
fn run(n: i64) -> i64 {
    let (a, b, c) = (n > 0, n > 1, n > 2);
    let mut x = n + 1;
    if a && b || c {
        x *= 2;
    }
    x += 3 + 5 + 6 + 7;
    if a {
        x += n;
    }
    x + 2
}

/// **Functions held in a list answer as written**, under the heap check:
/// each captured set of three to seven bytes, and one that captured only a
/// unit, is read back where the function runs.
#[test]
fn functions_held_in_a_list_answer_as_written() {
    let asserts: Vec<String> = (0..6)
        .map(|n| format!("    assert.equal(got.getOr({n}, -1), {});", run(n)))
        .collect();
    let test = format!(
        "{SOURCE}\ntest \"held closures\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n\
         \x20   let got = list.range(ctx, 0, 6).map(ctx, fn(n) => run(n));\n{}\n}}\n",
        asserts.join("\n")
    );
    crate::match_moves::passes_with("held-closures", "", &test, 1);
}

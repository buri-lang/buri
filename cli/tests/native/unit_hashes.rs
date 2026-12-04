//! A derived `Hash` over a value holding `()`: in a struct's field, inside a
//! tuple field, and as a variant's payload. Equal values hash alike, and the
//! other parts still tell values apart.
//!
//! Each run is a real `buri test` over a repository, under the heap check, on
//! JavaScript and on every native backend this toolchain has built in.

use crate::hand_written_impls::{every_backend, repository};

const UNITS: &str = r#"from "core/testing/assert" import * as assert;

struct Marked {
    id: Int,
    mark: (),
}

derive Equal, Hash for Marked;

struct Paired {
    pair: ((), Int),
}

derive Equal, Hash for Paired;

enum Slot {
    Empty(()),
    Full(Int),
}

derive Equal, Hash for Slot;

test "a struct holding () hashes equal values alike" {
    assert.equal(Marked { id: 4, mark: () }.hash(), Marked { id: 4, mark: () }.hash());
}

test "a struct holding () still hashes its other fields" {
    assert.notEqual(Marked { id: 4, mark: () }.hash(), Marked { id: 5, mark: () }.hash());
}

test "a tuple holding () hashes as its other parts do" {
    assert.equal(Paired { pair: ((), 3) }.hash(), Paired { pair: ((), 3) }.hash());
    assert.notEqual(Paired { pair: ((), 3) }.hash(), Paired { pair: ((), 4) }.hash());
}

test "a variant holding () hashes apart from its sibling" {
    assert.equal(Slot.Empty(()).hash(), Slot.Empty(()).hash());
    assert.notEqual(Slot.Empty(()).hash(), Slot.Full(0).hash());
}
"#;

#[test]
fn a_derived_hash_over_a_value_holding_unit_follows_equality_on_every_backend() {
    let repo = repository("unit-hashes", UNITS);
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 0, "{context}");
        assert!(stdout.contains("4 passed, 0 failed"), "{context}");
    }
}

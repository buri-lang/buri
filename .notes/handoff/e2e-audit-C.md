# e2e audit C: type-check diagnostics

Decisions: `~/.buri-agent/e2e-audit-2026-12-05/e2e-audit-2026-12-05.md`.

Done:

- C1–C6, C12–C15, C17: 8839d083d.
- C7: D's faf9f7c1e.
- G13: f0ee2a06a. A platform-only operation is refused at the call that reaches it.
- A8: d8d6dfb43. `buri format` drops a number's leading zeros.
- A9: 081a6b81c. Every kind of nesting stops at 256 levels.
- C11: 74ec07c23.
- C8, C9, C10, C18, C19, C22–C25: 60fec3020.
  - C8: two contexts built apart unify once their bindings agree.
  - C9: a literal's bindings are sorted by effect, so their order no longer makes another type.
  - C10: suggestions are filtered by kind. The distance limit dropped by one, and a swap of neighbours counts as one edit.
  - C24: new code `circular-re-export`, reported once per cycle.

Still open:

- C16: print annotations as written. `Int` and `I64` intern to one type, so this needs the written spelling carried alongside the type.
- C20: derived `Add` on any struct, folded field by field. Today `derived_operator` in middle/monomorphize.rs handles only a one-field struct of a primitive. The derive itself should refuse a field without `Add`.
- C21: cross-build refusals. The goldens differ in the agent pool, which has the musl std, so they can't be blessed there.

Ambiguous calls:

- `let _ =` stays in the statement-not-unit and statement-outside-test fixes until the audit settles D7/D20.
- G13 is checked where native refusals are reported, using call-site spans, not in the checker.
- C8 accepts the program by unifying binding types when either context was built with a type still unknown. A context built in a generic body (non-empty args) isn't covered.
- C9 evaluates binding values in effect order, the way a struct literal evaluates fields in declaration order.
- An operand mismatch keeps both operands in the tree as an error-typed block, so the language server still colours them.

Landing: not started, because of the 02:43 to 05:00 quiet window. The branch is rebased on origin/main (349affb7b), and the checking, failing, linting, recovery, formatting, build, language and docs suites pass. Still to do: run coverage, then `/tmp/buri-land.sh --name e2e-audit-C`.

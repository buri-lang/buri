# Editing a diagnostic page

Every code the toolchain emits has one page: `crates/docs/src/docs/errors/<code>.md` for
a compiler or build diagnostic, `crates/docs/src/docs/lints/<code>.md` for a `buri lint`
finding. The `---` block at the top is the wording the diagnostic prints. The
markdown below it is the explanation that prints under the diagnostic the first
time the code comes up in a run.

## The frontmatter

```yaml
---
title: Type arguments qualify a function, not a value
severity: warning
message: explicit type arguments qualify a function or a call
label: this is not a function
note: comparison operators do not chain
fix: attach the type arguments to the call, as in `{function}<Str>(x)`
reproduction: none
adapted-from: some-guide (https://example.invalid/some-guide) guides/the-file.md, © 2026 An Author, used under the MIT license
---
```

| Key | Required | What it is |
|---|---|---|
| `title` | yes | The line the docs index shows. **Never printed in a diagnostic.** A declarative sentence stating the rule — "A name is declared once", not "Duplicate declaration". |
| `severity` | no, defaults to `error` | `error` or `warning`, matching what the emission site built. Every page under `lints/` writes `warning`, because a page omitting it would silently default to the wrong one. |
| `message` | yes | The sentence after `error: ` / `warning: `. |
| `label` | no | The phrase printed beside the carets, under the `^^^` span. |
| `note` | no | One `= note:` line of background — *why* the rule exists, not what to do. A call site may push further notes, and they land after this one. |
| `fix` | no in the schema | The concrete edit, printed as `= fix:`. The reject corpus requires every compiler diagnostic to carry one, so a page omits it only when every emission site sets a `fix` of its own. |
| `reproduction` | no | The only value is `none`, and it means no single-file program can provoke this code — it needs a repository, a `BUILD.buri`, a `.proto`, a second module, or a process that runs too long. Any other page must carry a fenced `buri fail code=<code>` block. |
| `adapted-from` | no | Where a body adapted from somebody else's writing came from — source, file and licence. **Never printed in a diagnostic**; `buri docs error <code>` and `buri docs lint <code>` render it as the page's last line. |

Everything is a scalar: no lists, no maps. An unknown key is an error, so a
misspelled `mesage` fails the build instead of printing nothing.

A value is bare by default, and backticks and colons are ordinary characters in
one. Quote a value only when it would otherwise lose its edges: a leading
backtick, brace or quote, or leading and trailing whitespace that matters.
`'single'` quotes are literal.
`"double"` quotes take `\n`, `\t`, `\"` and `\\`, and reject any other escape.
A full-line `#` is a comment. Nothing may be indented, and a value spans one
line.

A page that will not parse stays out of the catalog rather than being half-read,
so the diagnostic prints without its wording and the tests fail with the page
and the line named.

## Templating

`{placeholder}` is the one piece of templating.

- **Names are `snake_case`, and spelled out.** `{function}`, never `{fn}` or
  `{fnName}`. A test enforces the shape.
- **`{{` and `}}` are the literal braces.** A fix that shows
  `` `impl Equal for ... { ... }` `` writes `{{ ... }}`, or the template would read
  `{ ... }` as a placeholder named `" ... "`.
- **There are no filters, no conditionals, and no pluralization.** The call site
  binds whole finished phrases. Where the wording varies by more than an
  interpolated name, the site sets that field itself after its last `bind`, and
  the page leaves it out.
- **Placeholders are allowed in `message`, `label`, `note` and `fix` only.**
  `title` and the body are static.
- **One code is one message.** Two emission sites that need genuinely different
  sentences are two rules and want two codes. Two sites whose sentences differ
  only in an interpolated noun are one code with a placeholder.

The emission site looks like this:

```rust
self.templated("type-arguments-on-value", span).bind("function", name);
// or, off a Diagnostic of your own:
Diagnostic::templated(code, span).with_bind("function", name)
```

`bind` re-renders the message, label, note and fix from the page every time, so
a `fix` a call site sets *before* a `bind` is erased. Set it after.

Three mistakes panic in a debug build — which is every test run — and in release
degrade to printing the template as written: a code with no page, a placeholder
nothing bound, and a binding no template uses. So renaming a placeholder is a
two-file edit: the page, and every site that binds it.

## How the body prints

Below the frontmatter, the page is freeform markdown. The toolchain prints it
under the diagnostic, wrapped to the terminal width, indented to the `= fix:`
column, and dimmed when colour is on. It never repeats what the frontmatter
already says: the `note` and the `fix` print immediately above it.

- **Once per code per run.** The set is process-wide, so a command that opens
  several sessions still owes the reader one copy.
- **`--dense` suppresses it**, on `build`, `test`, `lint`, `run` and `docs`.
- **`--error-format=json` never carries it.**
- **Four things are dropped before printing**: the `#` title, the fenced `text`
  specimen of the diagnostic itself, the `buri fail code=…` reproduction, and
  any heading those leave empty. A page that is frontmatter plus a reproduction
  therefore prints nothing at all.
- **Inline markdown is flattened.** `` `x` `` prints as `x` and `*x*` prints as
  `*x*` — the asterisks survive, so prefer backticks. A markdown numbered list
  renders as running prose.
- Write the body about the *rule*, not about the page's own example. The body is
  static and the diagnostic above it is not, so a body naming a concrete type
  will sooner or later sit under a diagnostic about a different one.

## How this is enforced

`documentation/errors.rs` and `documentation/lints.rs` carry the same tests:
every page parses, opens a `---` block, has a non-empty `title` and `message`,
appears once, carries a `code=<code>` reproduction unless it says
`reproduction: none`, spells every `{placeholder}` in `snake_case`, and points
every `see_also` at a real topic. Across the tree, every code a Rust source
attaches has a page, every reproduction still produces the code its page is
named after, and every rejected program's JSON diagnostic carries a `fix`.
A lint page's example is a `buri lint code=<code>` fence: it must compile, and
`buri lint` must report that code about it.

The golden corpora record rendered output: `cli/tests/reject/*/expected.{txt,json}`,
and `expected/*.{txt,json}` under `cli/tests/repositories/`, `cli/tests/failing/`
and `cli/tests/cli/`. Editing a `message`, `label`, `note` or `fix` changes them.

```
BURI_BLESS=1 cargo test -p buri
```

regenerates every one. Read the diff before you keep it. `expected.json` should
move only when a code was split or renamed, or when the data bound to a
placeholder changed. A `.txt` that moves with no `.json` beside it is a body
edit, which is expected. A `.txt` whose `error:` line changed is a rewording,
and it should be one you meant.

## The placeholder vocabulary

Every `{placeholder}` on every page, with what it holds. Values are strings the
call site has already finished. It does the quoting, the pluralization and the
joining; the template supplies the backticks.

| Placeholder | What it holds |
|---|---|
| `{arity}` | The number of elements a tuple or a tuple pattern has. Always the *N* in `{arity}-tuple`. |
| `{artifact}` | What a non-native platform produces, as the fix's subject: `JavaScript`, `a page`. |
| `{binding}` | What a context binding wrote where an effect belongs, as a noun phrase with its own backticks: `` the trait `Measurable` ``, `this type`. |
| `{block}` | Where an unknown build-file field was written, already described: `` a `binary` rule ``, `` a `tag` block ``, `REPO.buri`. |
| `{build_file}` | The `BUILD.buri` a fix edits, from the repository root. |
| `{call}` | The program's own call that reaches what a cross runtime lacks, with its own backticks (`` `actor.start` ``), or `the program` where no call outside the standard library does. |
| `{callee}` | What a miscounted call called, with its own backticks: `` `add` ``, or `this function` for a call through a value. |
| `{candidates}` | The schemas that could claim an ambiguous proto type name, sorted and joined with `, or `. |
| `{character}` | The character the lexer could not start a token with, as the source wrote it. |
| `{choices}` | The finished list of the bare words a build-file field accepts. |
| `{code}` | The code a generator asked to report under, which this toolchain has no page for. |
| `{code_point}` | That character's scalar value, in the lexer's own `{:04X}` form. |
| `{construct}` | The proto construct the reader refuses, by name (`service`). |
| `{container}` | `` a `Result` `` or `` an `Option` ``. Used twice in the one sentence. |
| `{count}` | How many of a thing were declared, with its noun from `diagnostics::counted` (`1 field`, `3 fields`); a lint binds the bare number. |
| `{cycle}` | The import stack from the first repeat onwards, already joined with ` -> `. |
| `{declaration}` | On the language pages, the whole noun phrase for the thing declared or hidden (`` field `a` ``, `` variant `Yes` of `T` ``). On the proto pages, what the file declared, already described (`` `syntax = "proto3"` ``). See the note below the table. |
| `{dependency}` | The label of the library in question (`//lib/store`). |
| `{depth}` | How many branch bodies enclose the reported one, itself included. |
| `{edition}` | `REQUIRED_EDITION` — the one Protobuf edition this reader implements. |
| `{effect}` | The effect's name. |
| `{escape}` | The one character after a backslash that is not an escape. |
| `{expected}` | What the declaration, the grammar or the schema says: a rendered type, a count with its noun (`2 arguments`, `no type arguments`), or a finished noun phrase (`` `;` ``, `a block`, `platform names`). |
| `{expected_plural}` | The plural of what a bare word should have been (`platforms`, `backends`), because the fix names the whole set. |
| `{exports}` | The names a test's import asked for, quoted and joined (`` `a`, `b` ``), or the phrase `what the test needs`. |
| `{feature}` | The `features.<name>` a schema wrote. |
| `{field}` | A field's name: a build-file field as the schema spells it (`sources`, `variant`), a struct field as the source wrote it, or the `sources`/`generators` a file belongs under. |
| `{field_type}` | The type of the field that blocks a derive. |
| `{fields}` | The `diagnostics::names` enumeration of the fields with no value, or with no pattern. |
| `{file}` | A file, from the repository root. |
| `{first_origin}` | The first of the two schemas that declare one proto type. |
| `{first_tag}` | The first of the two tags that forbid each other. |
| `{first_trait}` | The first of the two bounds declaring one method name, in the order the search met them — the fix quotes it. |
| `{found}` | What is there instead of `{expected}`. |
| `{from}` | The error type `?` would propagate. |
| `{from_target}` | The label of the package that depends. |
| `{function}` | The called function's name, or the name written to the left of the type arguments. |
| `{given}` | How many were given, as `diagnostics::were_given` phrases it (`1 was given`, `none were given`). |
| `{how}` | Who makes the edit an undeclared file needs: `buri gen` writes `sources` itself, and leaves `generators` to a person. |
| `{importer_file}` | The importing module's own file, so the note can say which rule it belongs to. |
| `{index}` | The tuple element, or the positional field, that was asked for. |
| `{known_features}` | The proto features this reader models, joined with `, `. |
| `{known_fields}` | The fields a build-file block accepts, joined with `, `. |
| `{last}` | The highest legal tuple index, which the fix names. |
| `{library_file}` | A library's `lib.buri`, from the repository root: where a re-export would go. |
| `{limit}` | The fixed lint threshold, bound from the constant in `lint.rs` so the number exists in one place. |
| `{lines}` | How many lines a function body spans, opening brace to closing brace inclusive. |
| `{literal}` | The literal exactly as the source wrote it — prefix, underscores and sign included. |
| `{marker}` | Which marker a comment carries: `TODO`, `FIXME` or `HACK`. |
| `{matched}` | How many values a pattern matched, with its noun (`1 value`). |
| `{message}` | A whole finished sentence somebody else wrote — today, a generator's own. |
| `{method}` | The method looked up in, or supplied to, a type or a trait. |
| `{methods}` | The `diagnostics::names` enumeration of the methods an `impl` is missing. |
| `{module}` | The module path two `import` statements both name, unquoted — the template supplies the backticks. |
| `{module_file}` | The colliding module's file, from the repository root (`lib/money/cents.buri`). |
| `{name}` | The identifier the diagnostic is about, where no narrower role name applies. See the note below the table. |
| `{operations}` | The intrinsic operations a toolchain cannot compile, quoted and joined by `diagnostics::names`. |
| `{output}` | A native output's variant, spelled the way a build file spells it — `linux-x86_64`, or `macos` where the output named none. **Not a target triple**: a triple carries the host's own architecture whenever the output named none, so a recorded diagnostic holding one pins the runner rather than the product. |
| `{operator}` | The operator's source text (`~`, `<<`, `Add`, `Negate`). |
| `{other}` | The label at the far end of the reported dependency edge. |
| `{owner}` | The label of the library whose surface or internals are being reached (`//lib/money`). |
| `{package}` | The label of the package the build-graph rule is reported against. |
| `{package_path}` | A package's path from the repository root, with no leading `//` — every use already prefixes it. |
| `{parent_package}` | The package that holds the colliding module. |
| `{path}` | The module path an import wrote, the schema path an `import` line spells, or the labels a generator's tool reaches its own target through, joined with ` -> `. |
| `{platform}` | The platform as a build file names it: `native`, `node`, `web`. |
| `{backend}` | A backend as `test.backends` spells it: `NATIVE`, `JS`. |
| `{position}` | Where `self` may appear, as a phrase: `a function's first parameter`, `the first parameter`. |
| `{problem}` | The whole message sentence, supplied by the call site. See “When a page binds its whole sentence”. |
| `{quoted_title}` | A test's title **with its quotes**, bound as `format!("{name:?}")`, so a title holding a quote or a backslash escapes exactly as it did. |
| `{radix}` | The base an integer prefix names, as a decimal number (`2`, `8`, `16`). |
| `{reached}` | Which way reachability went, as a finished phrase: `` both `lib.buri` and `main.buri` `` or `` neither `lib.buri` nor `main.buri` ``. |
| `{reaches}` | How the use was found: `imports` when an import names the library, `uses` when only method resolution reaches it. |
| `{reason}` | Why a proto construct is refused, or which of `build/actions.rs`'s three native gaps was hit (`NativeGap::reason`). |
| `{fix}` | The whole fix sentence, supplied by the call site, where the fix depends on which of several causes the diagnostic found (`NativeGap::fix`). |
| `{remedy}` | The whole fix sentence, supplied by the call site. |
| `{requirement}` | One of an entry's requirements, as a phrase (`declares no generic parameters`). |
| `{rule}` | The rule kind that owns the empty `test` block: `library` or `binary`. |
| `{second_origin}` | The second of the two schemas that declare one proto type. |
| `{second_tag}` | The second of the two tags that forbid each other. |
| `{second_trait}` | The second of the two bounds declaring one method name. |
| `{selector}` | An output as `--output` selects it: `native/linux-x86_64`, `node`. |
| `{seconds}` | A suite's declared `timeout_seconds`, or `0` when it declares none. Bound as a string; the `s` suffix is in the page. |
| `{source}` | A source file as the rule, or the directory walk, spells it — relative to its package. |
| `{subject}` | What takes the type arguments, with its own backticks: `` `Pair` ``, `` the type parameter `T` ``, `this function`. |
| `{surface}` | The path an import writes for a library's surface: `//lib/money`, or `//lib.buri` at the repository root. |
| `{tag}` | A tag's name as `REPO.buri` or a `tags` list wrote it. |
| `{target}` | The label of the target the rule is reported against. |
| `{tuple}` | `tuple` or `tuple type`, for the one rule both state. |
| `{test_source}` | The importing test source's file. |
| `{to}` | The error type the function returns. |
| `{to_target}` | The label of the dependency that is not visible. |
| `{tool}` | A `generators` entry's `tool`, exactly as the build file wrote it. |
| `{trait}` | The trait, or the effect, the diagnostic is about — without backticks, which the templates carry. |
| `{type}` | The rendered type, without backticks. |
| `{user}` | Whoever needs the dependency: the importing file's path at the import site, the package's label at the resolution site. |
| `{value}` | What the file wrote where a closed set of words, or a known feature value, was expected. |
| `{variant}` | The variant name after the dot, without the dot. |
| `{visible_to}` | `Workspace::visibility_list` — the finished list of who the dependency *is* visible to. |
| `{witness}` | The rendered uncovered pattern. |
| `{word}` | The reserved word as written. |
`{name}` is the fallback, for an identifier where no narrower word fits. Where
the thing has a role in the sentence, the vocabulary names it — `{function}`,
`{method}`, `{trait}`, `{type}`, `{variant}`, `{field}`, `{effect}`, `{tag}`,
`{module}`. Both mean "an identifier, already unbackticked", so move a page from
one to the other whenever its sentence reads better for it.

Three families stay parallel rather than unified, because their sentences are:
`{expected}` / `{found}`, `{expected}` / `{given}`, and `{expected}` /
`{matched}`.

`{arity}` is always the *N* in `{arity}-tuple`; `{count}` is a number in prose.
`{package_path}` is a path with no leading `//`; `{package}`, `{owner}`,
`{target}`, `{dependency}`, `{from_target}` and `{to_target}` are labels that
keep it.

`{declaration}` carries two meanings: the noun phrase for a thing declared on
`duplicate-declaration` and `private-to-module`, and the text of a schema's own
declaration on `proto-unsupported-edition`. The two never meet on one page.

A handful of pages are `message: {problem}`, each a helper whose dozen callers
all state the same rule. They are the exception, not a pattern to copy: a page
whose message is a placeholder is a page with nothing on it to edit.

## Naming a code

A code is `[subject-]adjective-thing` or `subject-relation`, and reads as a
short phrase: `unknown-module`, `impl-missing-method`, `self-outside-method`,
`type-argument-count`. An optional subject such as `proto-`, `tool-`, `tag-`,
`entry-` or `build-` comes first.

Adjectives go before the thing, one meaning each:

- `unknown`: names something that doesn't exist.
- `missing`: something required is absent.
- `duplicate`: given twice.
- `invalid`: a malformed literal or value.
- `untyped`: nothing gives it a type.
- `misplaced`: in the wrong place, when no one place is the right one.
- `unused`, `retired`, `circular`, `ambiguous`, `unreachable`, `unterminated`.

Relations go after the subject:

- `-not-<kind>`: the wrong kind of thing.
- `-outside-<place>`: the wrong place.
- `-mismatch`: two things disagree.
- `-count`: the wrong number.
- `-unavailable`: this toolchain build lacks it.
- `-unsupported`: the language or reader lacks it.

No articles, possessives or `wrong`, and words spelled out (`dependency`, not
`dep`) except `ctx` and `impl`. A lint code is also a `REPO.buri` field, so
renaming one renames the field.

## Adding a code

1. Write `crates/docs/src/docs/errors/<code>.md` — frontmatter, then the
   fenced `buri fail code=<code>` reproduction, or `reproduction: none`.
2. Register it in `crates/docs/src/documentation/errors.rs` (or `lints.rs`), in the
   sorted list, with the page's title repeated verbatim and a `see_also` only
   where a chapter sets the rule out at length.
3. Emit it with `Diagnostic::templated`, binding exactly the placeholders the
   page uses.
4. `BURI_BLESS=1 cargo test -p buri`, and read the diff.

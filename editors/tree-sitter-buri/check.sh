#!/bin/sh
# The agreement test: the tree-sitter grammar and the compiler's own parser
# say the same thing about every Buri source in the repository.
#
# `grammar.js` is GENERATED from `crates/docs/src/docs/grammar.ebnf`, and a cargo test
# holds the two together byte for byte. That leaves one thing a cargo test
# cannot check, because it needs the tree-sitter CLI and the toolchain may not
# depend on an external tool: whether the generated grammar actually parses
# Buri. That is this script.
#
#   editors/tree-sitter-buri/check.sh
#
# The arbiter is the toolchain itself, asked here and now:
#
#   cargo run -q -p buri --example parse_verdicts < paths
#
# prints `parses` or `rejects` for each path. Nothing is recorded between the
# two — a checked-in file of verdicts would be a readout of what the compiler
# does, and it would go stale exactly when the answer starts to matter.
#
# A program the compiler turns away is turned away at a stage, and only the
# first stage is a claim about syntax: a case in `cli/tests/reject/` that fails
# type checking is well-formed Buri, and a syntax tree of it must be clean. So:
#
#   parses   zero ERROR and zero MISSING nodes.
#   rejects  at least one, unless the file is named in DIVERGENCES below.
#
# The `rejects` direction is the half that catches a grammar which has become
# too permissive, which is the failure a corpus of valid programs cannot see.
#
# Doc-example fences are not here: they are fragments as often as modules, and
# `cargo test -p buri --test docs examples::` compiles every one of them
# against the real compiler, which is a stronger check than a syntax tree.

set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)

for tool in tree-sitter cargo; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "$tool is not on PATH" >&2
    exit 2
  fi
done

# Four files where the compiler and a syntax tree are *meant* to disagree.
# Each is a rule the grammar deliberately does not encode, because encoding it
# would mean an editor showing a red squiggle exactly where the compiler has a
# sentence to say instead:
#
#   chained_comparison            comparison is non-associative in the EBNF;
#                                 tree-sitter is given left-associativity so
#                                 that `chained-comparison` is what a reader
#                                 sees rather than a parse failure. That
#                                 non-associativity is also what makes
#                                 `f<A>(x)` readable as a call, so this is the
#                                 one divergence the grammar leans on twice:
#                                 the left-associative reading is what keeps
#                                 `a < b > c` a comparison here, and the
#                                 `@conflicts` group's dynamic precedence is
#                                 what makes `a < b > (c)` a call in both.
#   reserved_word_return_as_function,
#   reserved_word_while_as_binding
#                                 `while` is not a keyword, it is a word the
#                                 lexer refuses. A grammar cannot refuse a word
#                                 without refusing the program the compiler's
#                                 own error message is about.
#   reserved_word_test_as_function
#                                 a keyword where an identifier is expected.
#                                 tree-sitter's keyword extraction reads it as
#                                 an identifier, which is what makes error
#                                 recovery work at all.
#   declaration_without_a_body    `fn total(a: Int): Int;` is the shape of a
#                                 trait method's signature, and the grammar
#                                 has one production for both; the compiler
#                                 refuses the body-less form at the top level.
#   float_as_a_tuple_index        `.0.1` is one float token to the lexer;
#                                 tree-sitter lexes by context and reads two
#                                 tuple indices.
#   integer_too_wide,
#   hex_integer_too_wide,
#   float_too_large,
#   not_a_tuple_index             a bound on a literal's value (128 bits, a
#                                 float's range, a tuple's arity); a grammar
#                                 has no arithmetic.
#   module_doc_not_first,
#   a_late_module_doc_...         `//!` must come first; a comment is an extra
#                                 to the grammar, so its position is nothing
#                                 the grammar can see.
#   not_a_scalar_value,
#   unbraced_unicode_escape,
#   unknown_escape,
#   unterminated_unicode_escape   what an escape inside a string means is the
#                                 lexer's; the grammar's string token is any
#                                 run between the quotes.
#
# This is an authored list with a reason for each line, not a record of what
# happened last time it ran. It may only shrink: a file on it that has started
# to agree is reported below, so it cannot quietly become an excuse for
# something else.
DIVERGENCES="\
cli/tests/reject/chained_comparison/main.buri
cli/tests/reject/reserved_word_return_as_function/main.buri
cli/tests/reject/reserved_word_test_as_function/main.buri
cli/tests/reject/reserved_word_while_as_binding/main.buri
cli/tests/reject/declaration_without_a_body/main.buri
cli/tests/reject/float_as_a_tuple_index/main.buri
cli/tests/reject/integer_too_wide/main.buri
cli/tests/reject/hex_integer_too_wide/main.buri
cli/tests/reject/float_too_large/main.buri
cli/tests/reject/module_doc_not_first/main.buri
cli/tests/repositories/syntax/a_late_module_doc_moves_to_the_top/repo/lib/notes/lib.buri
cli/tests/reject/not_a_scalar_value/main.buri
cli/tests/reject/not_a_tuple_index/main.buri
cli/tests/reject/unbraced_unicode_escape/main.buri
cli/tests/reject/unknown_escape/main.buri
cli/tests/reject/unterminated_unicode_escape/main.buri"

# The corpus: every file in the repository whose text is Buri rather than
# textproto.
#
#   `expected/` under `tests/repositories` is left out, because a recorded
#   `buri gen` output is a `BUILD.buri` under a name ending in `.buri` and is
#   not Buri at all.
#   `.buri/` is a build output directory that a test run leaves behind, and it
#   is also a directory whose own name ends in `.buri`.
sources() {
  find "$@" \
    -type d -name '.buri' -prune -o \
    -type f \
    -name '*.buri' \
    ! -name '*BUILD.buri' \
    ! -name '*REPO.buri' \
    ! -path '*/expected/*' \
    -print \
    | sort
}

STDLIB_DIR=crates/stdlib/src/compiler/standard_library/sources
CORPUS_DIRS="crates/docs/src/docs/harness
cli/tests/example
cli/tests/conformance
cli/tests/crash
cli/tests/golden_javascript
cli/tests/reject
cli/tests/repositories"

echo "asking the toolchain what parses..." >&2
# Two questions, because there are two dialects and only one of them is the
# language a person writes: inside a bundled standard library module a `fn` may
# be declared with no body, and everywhere else that parses and is then turned
# away by a rule. Asking the wrong one would report a rejection the compiler
# never makes of these files.
verdicts=$(
  cd "$root"
  verdicts_bin="$root/target/debug/examples/parse_verdicts"
  if [ ! -x "$verdicts_bin" ]; then
    cargo build -q -p buri --example parse_verdicts
  fi
  sources "$STDLIB_DIR" | "$verdicts_bin" --stdlib
  # shellcheck disable=SC2086
  sources $CORPUS_DIRS | "$verdicts_bin"
)

cd "$here"
tree-sitter generate >/dev/null

# Every query has to compile too. A highlight query naming a node the grammar
# no longer has fails silently in an editor — it just stops colouring.
# The queries live once, where Zed needs them. A second copy here would be a
# second thing to keep in step.
for q in ../zed/languages/buri/*.scm; do
  if ! tree-sitter query "$q" "$root/$STDLIB_DIR/option.buri" >/dev/null 2>&1; then
    echo "FAIL  $q does not compile against the grammar" >&2
    tree-sitter query "$q" "$root/$STDLIB_DIR/option.buri" >&2 || true
    exit 1
  fi
done

# ...against the grammar *in this directory*. Zed compiles the same queries
# against the grammar at the commit `../zed/extension.toml` pins, and those are
# two different trees the moment the grammar moves and the pin does not. A query
# that fails to compile there is worse than a query that colours nothing: the
# language fails to load, and a `.buri` file opens with no language at all —
# while `BUILD.buri` goes on working, because the other grammar's pin still
# matches its queries. That is the shape of the bug this guards.
#
# The pinned tree cannot be read from here: Zed fetches it from GitHub and CI
# clones one commit deep. What can be read is the digest recorded beside the pin,
# of the two files that decide which node types a query may name. `src/parser.c`
# is not among them — it is generated above, so hashing it would tie this to the
# tree-sitter CLI's version rather than to the grammar.
digest() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi \
    | cut -d' ' -f1
}

manifest=../zed/extension.toml
section='/^\[grammars\.buri\]$/,/^\[/'
recorded=$(sed -n "$section"'{ s/^# grammar-sha256 = "\([0-9a-f]*\)"$/\1/p; }' "$manifest")
actual=$(cat grammar.js src/scanner.c | digest)

if [ -z "$recorded" ]; then
  echo "FAIL  $manifest has no \`# grammar-sha256\` under [grammars.buri]" >&2
  echo "      that line is what holds the pin to the grammar; it may not be dropped" >&2
  exit 1
fi

if [ "$recorded" != "$actual" ]; then
  echo "FAIL  the grammar has changed and $manifest still pins the old one" >&2
  echo "      recorded $recorded" >&2
  echo "      grammar  $actual" >&2
  echo "      Push this grammar, then set [grammars.buri] \`commit\` to the commit" >&2
  echo "      that holds it and \`# grammar-sha256\` to the digest above." >&2
  exit 1
fi

# A query that compiles can still colour nothing. `check_highlighting.sh` runs
# the query engine and the language server over one fixture and asserts a named
# capture and a named token type for each of its tokens.
BURI_TS_GENERATED=1 "$here/check_highlighting.sh"

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT INT TERM
: > "$scratch/expected.lines"
: > "$scratch/files.nul"
while IFS= read -r line; do
  [ -n "$line" ] || continue
  expected=${line%%[[:space:]]*}
  file=${line#"$expected"}
  file=${file#"${file%%[![:space:]]*}"}
  [ -n "$file" ] || continue
  printf '%s\t%s\n' "$file" "$expected" >> "$scratch/expected.lines"
  printf '%s\0' "$file" >> "$scratch/files.nul"
done <<EOF
$verdicts
EOF

cores=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)

# Parse all corpus files in parallel using NUL-delimited paths so spaces,
# quotes, and backslashes in filenames are preserved intact.
xargs -0 -P "$cores" -n 1 sh -c '
    root=$1; file=$2
    if [ ! -f "$root/$file" ]; then
      printf "%s\terror\n" "$file"
      exit 0
    fi
    out=$(tree-sitter parse "$root/$file" 2>&1)
    rc=$?
    if printf "%s\n" "$out" | grep -q "ERROR\|MISSING"; then
      printf "%s\trejects\n" "$file"
    elif [ "$rc" -ne 0 ]; then
      printf "%s\terror\n" "$file"
    else
      printf "%s\tparses\n" "$file"
    fi
  ' _ "$root" < "$scratch/files.nul" > "$scratch/actual.lines"

LC_ALL=C sort -t '	' -k1,1 "$scratch/expected.lines" > "$scratch/expected.sorted"
LC_ALL=C sort -t '	' -k1,1 "$scratch/actual.lines" > "$scratch/actual.sorted"

cut -f1 "$scratch/expected.sorted" > "$scratch/expected.files"
cut -f1 "$scratch/actual.sorted" > "$scratch/actual.files"
if ! cmp -s "$scratch/expected.files" "$scratch/actual.files"; then
  echo "FAIL  tree-sitter verdict list does not match compiler file list" >&2
  diff -u "$scratch/expected.files" "$scratch/actual.files" | head -n 40 >&2 || true
  exit 1
fi

paste "$scratch/expected.sorted" "$scratch/actual.sorted" > "$scratch/paired"

failures=0
count=0
diverged=0

while IFS='	' read -r file expected actual_file tree; do
  [ -n "$file" ] || continue
  if [ "$file" != "$actual_file" ]; then
    echo "FAIL  misaligned verdict rows: $file vs $actual_file" >&2
    exit 1
  fi
  count=$((count + 1))

  if [ "$tree" = error ]; then
    failures=$((failures + 1))
    echo "FAIL  tree-sitter failed to parse $file" >&2
    tree-sitter parse "$root/$file" 2>&1 | head -n 5 >&2 || true
    continue
  fi

  known=no
  case "
$DIVERGENCES
" in *"
$file
"*) known=yes ;;
  esac

  if [ "$known" = yes ]; then
    # A divergence is a file the compiler rejects and the grammar accepts.
    # Anything else about it, including agreement, is news.
    diverged=$((diverged + 1))
    if [ "$expected" != rejects ] || [ "$tree" != parses ]; then
      failures=$((failures + 1))
      echo "FAIL  $file is listed as a divergence but is not one" >&2
      echo "      the parser says $expected and the syntax tree says $tree" >&2
    fi
    continue
  fi

  if [ "$tree" != "$expected" ]; then
    failures=$((failures + 1))
    if [ "$expected" = parses ]; then
      echo "FAIL  $file parses, but its syntax tree has an error" >&2
      tree-sitter parse "$root/$file" 2>&1 | grep -m 1 'ERROR\|MISSING' >&2
    else
      echo "FAIL  $file does not parse, but its syntax tree is clean" >&2
      echo "      the grammar accepts something the compiler rejects" >&2
    fi
  fi
done < "$scratch/paired"

# A corpus that discovers nothing passes every assertion, which is the same
# floor the Rust harness insists on (`cli/tests/harness/mod.rs`).
if [ "$count" -lt 400 ]; then
  echo "only $count files were asked about; the corpus is not where this script thinks" >&2
  exit 1
fi

if [ "$failures" -ne 0 ]; then
  echo "$failures of $count files disagree" >&2
  exit 1
fi

echo "$count files agree with the compiler ($diverged known divergences), and every query compiles"

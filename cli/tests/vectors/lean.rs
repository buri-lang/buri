//! Replays the Lean formalisation's exhaustiveness verdicts against the real
//! checker.
//!
//! `formal/` mechanises `semantics/exhaustiveness.rs` — the usefulness
//! algorithm, the array-length bound, the `expand`/`expand_lengths` pre-passes
//! — and proves that an accepted `match` really does cover its scrutinee's
//! type. A proof about a *model* is only worth what the model's fidelity is
//! worth, and nothing but a test keeps the two from drifting apart.
//!
//! So the Lean side enumerates `match` statements, runs its own algorithm on
//! each, and writes `(program, verdict)` pairs to
//! `formal/vectors/exhaustiveness.txt`. This test compiles every one of them
//! through the ordinary driver and asserts the two agree — on exhaustiveness
//! *and* on which arms are unreachable.
//!
//! The vectors are checked in, so running the Rust suite never needs Lean.
//! Regenerate them with:
//!
//! ```sh
//! cd formal && lake env lean --run Vectors.lean
//! ```
//!
//! ## What this does and does not catch
//!
//! It compares verdicts, not diagnostics: a disagreement means the Lean model
//! and the Rust checker compute different answers, which invalidates the
//! proofs. It says nothing about *which* case a diagnostic names — the reject
//! corpus's exact-output goldens are the right tool for that, and they exist.
//!
//! It goes through `driver::analyze_snippet`, the same entry point the
//! documentation harness uses, so every vector also exercises the parser, name
//! resolution and the type checker on its way to the exhaustiveness pass. A
//! vector that fails to compile for any *other* reason is a failure here too:
//! it means the Lean pattern pool and the Buri surface syntax have drifted.
use std::path::{Path, PathBuf};

use buri::compiler::driver;
use buri::compiler::modules::Role;
use buri::diagnostics::SourceMap;

/// One enumerated `match`, with what the Lean model said about it.
struct Vector {
    id: u32,
    exhaustive: bool,
    unreachable: Vec<usize>,
    scrutinee: String,
    arms: Vec<String>,
}

/// How many vectors share one compiled module. The standard library is loaded
/// once per `analyze_snippet` call and dominates the cost, so batching is what
/// keeps this test under a couple of seconds.
const BATCH: usize = 64;

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is <root>/cli.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn load() -> (Vec<String>, Vec<Vector>) {
    let path = repo_root().join("formal/vectors/exhaustiveness.txt");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));

    let mut prelude = Vec::new();
    let mut vectors = Vec::new();
    for (lineno, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields[0] == "P" {
            prelude.push(fields[1].to_string());
            continue;
        }
        assert!(
            fields.len() >= 5,
            "{}:{}: a vector needs id, verdict, unreachable, type and at least one arm",
            path.display(),
            lineno + 1
        );
        let id: u32 = fields[0].parse().expect("vector id");
        let exhaustive = match fields[1] {
            "E" => true,
            "N" => false,
            other => panic!(
                "{}:{}: verdict must be E or N, found {other:?}",
                path.display(),
                lineno + 1
            ),
        };
        let unreachable = if fields[2] == "-" {
            Vec::new()
        } else {
            fields[2]
                .split(',')
                .map(|n| n.parse().expect("arm index"))
                .collect()
        };
        vectors.push(Vector {
            id,
            exhaustive,
            unreachable,
            scrutinee: fields[3].to_string(),
            arms: fields[4..].iter().map(|s| s.to_string()).collect(),
        });
    }
    (prelude, vectors)
}

/// Where each vector, and each of its arms, lives in the assembled module.
struct Layout {
    id: u32,
    /// Byte range of the whole function.
    body: std::ops::Range<usize>,
    /// Byte range of each arm's line, in arm order.
    arms: Vec<std::ops::Range<usize>>,
}

/// One module holding `BATCH` vectors, each as its own function. Every arm sits
/// on a line of its own, which is what makes a diagnostic's span attributable
/// to an arm.
fn assemble(prelude: &[String], batch: &[Vector]) -> (String, Vec<Layout>) {
    let mut src = String::new();
    for line in prelude {
        src.push_str(line);
        src.push('\n');
    }
    let mut layouts = Vec::new();
    for v in batch {
        src.push('\n');
        let start = src.len();
        src.push_str(&format!(
            "fn v{}(x: {}): Int {{\n  match (x) {{\n",
            v.id, v.scrutinee
        ));
        let mut arms = Vec::new();
        for arm in &v.arms {
            let arm_start = src.len();
            src.push_str(&format!("    {arm} => 0,\n"));
            arms.push(arm_start..src.len());
        }
        src.push_str("  }\n}\n");
        layouts.push(Layout {
            id: v.id,
            body: start..src.len(),
            arms,
        });
    }
    (src, layouts)
}

/// What the Rust checker said about one vector.
#[derive(Default)]
struct Observed {
    exhaustive: bool,
    unreachable: Vec<usize>,
}

fn check_batch(prelude: &[String], batch: &[Vector]) -> Vec<(u32, Observed)> {
    let (src, layouts) = assemble(prelude, batch);
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "lean_vectors.buri", &src, Role::Source);

    let mut observed: Vec<(u32, Observed)> = layouts
        .iter()
        .map(|l| {
            (
                l.id,
                Observed {
                    exhaustive: true,
                    unreachable: Vec::new(),
                },
            )
        })
        .collect();

    for d in &analysis.diagnostics.items {
        let at = d.span.start as usize;
        let which = layouts.iter().position(|l| l.body.contains(&at));
        match d.code.as_deref() {
            Some("match-not-exhaustive") => {
                let i = which.unwrap_or_else(|| {
                    panic!("a `match-not-exhaustive` at byte {at} belongs to no vector")
                });
                observed[i].1.exhaustive = false;
            }
            Some("unreachable-arm") => {
                let i = which.unwrap_or_else(|| {
                    panic!("an `unreachable-arm` at byte {at} belongs to no vector")
                });
                let arm = layouts[i]
                    .arms
                    .iter()
                    .position(|r| r.contains(&at))
                    .unwrap_or_else(|| {
                        panic!("an `unreachable-arm` at byte {at} belongs to no arm")
                    });
                observed[i].1.unreachable.push(arm);
            }
            // The Rust checker asks about each `|` alternative of an arm; the
            // Lean model asks about the arm. That is a difference in
            // *granularity* and not in verdict: an arm is unreachable exactly
            // when every one of its alternatives is, and when that happens the
            // checker reports `unreachable-arm` and not this one. So a
            // vector's recorded arm list stays comparable, and this code is
            // attributed to its vector and then dropped rather than counting
            // as the drift the arm below is looking for.
            //
            // Teaching the model alternative granularity would let this be
            // compared too, which is why the attribution is still asserted.
            Some("unreachable-alternative") => {
                which.unwrap_or_else(|| {
                    panic!("an `unreachable-alternative` at byte {at} belongs to no vector")
                });
            }
            other => panic!(
                "unexpected diagnostic {:?} while compiling the vector corpus: {}\n\
                 this means the Lean pattern pool and the Buri surface syntax have drifted.\n\
                 source:\n{src}",
                other, d.message
            ),
        }
    }
    for (_, o) in observed.iter_mut() {
        o.unreachable.sort_unstable();
    }
    observed
}

#[test]
fn lean_and_rust_agree_on_exhaustiveness() {
    let (prelude, vectors) = load();
    assert!(!prelude.is_empty(), "the vector file carries no prelude");
    assert!(
        vectors.len() > 500,
        "expected the enumerated corpus, found {} vectors",
        vectors.len()
    );

    let mut failures = Vec::new();
    for batch in vectors.chunks(BATCH) {
        for (id, observed) in check_batch(&prelude, batch) {
            let v = batch.iter().find(|v| v.id == id).unwrap();
            let arms = v.arms.join(" | ");
            if observed.exhaustive != v.exhaustive {
                failures.push(format!(
                    "v{id} ({}: {arms}): Lean says {}, the checker says {}",
                    v.scrutinee,
                    if v.exhaustive {
                        "exhaustive"
                    } else {
                        "not exhaustive"
                    },
                    if observed.exhaustive {
                        "exhaustive"
                    } else {
                        "not exhaustive"
                    },
                ));
            }
            if observed.unreachable != v.unreachable {
                failures.push(format!(
                    "v{id} ({}: {arms}): Lean says arms {:?} are unreachable, the checker says {:?}",
                    v.scrutinee, v.unreachable, observed.unreachable
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "the Lean model and the checker disagree on {} of {} vectors:\n{}",
        failures.len(),
        vectors.len(),
        failures.join("\n")
    );
}

/// The formal analogue of `language/conformance.rs`'s canary: agreement is evidence only
/// if disagreement would be *visible*. This drives two `match` statements whose
/// answers are not in doubt through the same observation path the comparison
/// uses — compile, read the diagnostics, attribute them by byte range — and
/// asserts it sees them.
#[test]
fn the_bridge_can_detect_a_disagreement() {
    let (prelude, _) = load();

    let missing = Vector {
        id: 999_001,
        exhaustive: true, // the claim, deliberately wrong
        unreachable: Vec::new(),
        scrutinee: "Color".to_string(),
        arms: vec![".Red".to_string()],
    };
    let seen = check_batch(&prelude, std::slice::from_ref(&missing));
    assert!(
        !seen[0].1.exhaustive,
        "a `match` on `Color` covering only `.Red` was not reported non-exhaustive; \
         the bridge would accept any claim about exhaustiveness"
    );

    let shadowed = Vector {
        id: 999_002,
        exhaustive: true,
        unreachable: Vec::new(), // the claim, deliberately wrong
        scrutinee: "Color".to_string(),
        arms: vec!["_".to_string(), ".Red".to_string()],
    };
    let seen = check_batch(&prelude, std::slice::from_ref(&shadowed));
    assert_eq!(
        seen[0].1.unreachable,
        vec![1],
        "an arm shadowed by a preceding `_` was not attributed to arm 1; \
         the bridge would accept any claim about reachability"
    );
}

/// The corpus is only evidence if it contains the cases that used to be wrong.
/// `formal/findings/README.md` 6 is a nested alternation the checker rejected;
/// this asserts the corpus still covers that shape, so a future edit to the
/// pattern pool cannot quietly drop it.
#[test]
fn the_corpus_covers_the_nested_alternation() {
    let (_, vectors) = load();
    let nested: Vec<&Vector> = vectors
        .iter()
        .filter(|v| v.arms.iter().any(|a| a.contains("(true | false)")))
        .collect();
    assert!(
        nested.len() > 20,
        "expected the nested-alternation vectors, found {}",
        nested.len()
    );
    assert!(
        nested.iter().any(|v| v.exhaustive && v.arms.len() > 1),
        "expected at least one exhaustive match built from a nested alternation"
    );
}

/// Replays every certificate vector exported by `formal/CertVectors.lean`
/// against `buri_verify::cert::check` so the Rust checker and Lean 4
/// formalization (`formal/Buri/Verify/Cert.lean`) never drift apart.
#[test]
fn lean_certificate_vectors_match() {
    use buri::compiler::verify::cert;

    let path = repo_root().join("formal/vectors/cert.txt");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let vectors =
        cert_sexpr::parse_vectors(&text).unwrap_or_else(|e| panic!("parse cert vectors: {e}"));
    assert!(
        vectors.len() >= 90,
        "expected >= 90 cert vectors, got {}",
        vectors.len()
    );
    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    for v in &vectors {
        let got = cert::check(&v.env, &v.proof);
        match &v.verdict {
            cert_sexpr::Verdict::Ok(expected) => {
                assert_eq!(
                    got.as_ref(),
                    Some(expected),
                    "vector #{} ({}) disagreed on OK verdict",
                    v.id,
                    v.name
                );
                ok_count += 1;
            }
            cert_sexpr::Verdict::Err => {
                assert_eq!(
                    got, None,
                    "vector #{} ({}) should have been rejected",
                    v.id, v.name
                );
                err_count += 1;
            }
        }
    }
    assert!(
        ok_count >= 40 && err_count >= 40,
        "expected balanced OK/ERR vectors, got {ok_count} OK and {err_count} ERR"
    );
}

/// S-expression parser matching `formal/CertVectors.lean`'s output format in
/// `formal/vectors/cert.txt`.
mod cert_sexpr {
    use buri::compiler::verify::cert::{Fact, Proof, Term};

    #[derive(Debug, PartialEq, Eq)]
    pub enum Verdict {
        Ok(Fact),
        Err,
    }

    pub struct Vector {
        pub id: u32,
        pub name: String,
        pub verdict: Verdict,
        pub env: Vec<Fact>,
        pub proof: Proof,
    }

    pub fn parse_vectors(text: &str) -> Result<Vec<Vector>, String> {
        let mut out = Vec::new();
        for (line_idx, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line_no = line_idx.saturating_add(1);
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 5 {
                return Err(format!(
                    "line {line_no}: expected 5 columns, got {}",
                    cols.len()
                ));
            }
            let id: u32 = cols
                .first()
                .ok_or_else(|| "missing id".to_string())?
                .parse()
                .map_err(|e| format!("line {line_no}: bad id: {e}"))?;
            let name = (*cols.get(1).ok_or_else(|| "missing name".to_string())?).to_string();
            let verdict_str = *cols.get(2).ok_or_else(|| "missing verdict".to_string())?;
            let verdict = if verdict_str == "ERR" {
                Verdict::Err
            } else if let Some(rest) = verdict_str.strip_prefix("OK ") {
                let mut p = Parser::new(rest);
                let f = p.fact()?;
                p.expect_eof()?;
                Verdict::Ok(f)
            } else {
                return Err(format!("line {line_no}: bad verdict `{verdict_str}`"));
            };
            let env_str = *cols.get(3).ok_or_else(|| "missing env".to_string())?;
            let mut ep = Parser::new(env_str);
            ep.expect("(")?;
            let mut env = Vec::new();
            while ep.peek() != Some(")") {
                env.push(ep.fact()?);
            }
            ep.expect(")")?;
            ep.expect_eof()?;

            let proof_str = *cols.get(4).ok_or_else(|| "missing proof".to_string())?;
            let mut pp = Parser::new(proof_str);
            let proof = pp.proof()?;
            pp.expect_eof()?;

            out.push(Vector {
                id,
                name,
                verdict,
                env,
                proof,
            });
        }
        Ok(out)
    }

    struct Parser {
        tokens: Vec<String>,
        pos: usize,
    }

    impl Parser {
        fn new(s: &str) -> Self {
            let padded = s.replace('(', " ( ").replace(')', " ) ");
            let tokens = padded.split_whitespace().map(str::to_string).collect();
            Parser { tokens, pos: 0 }
        }

        fn peek(&self) -> Option<&str> {
            self.tokens.get(self.pos).map(String::as_str)
        }

        fn next(&mut self) -> Result<&str, String> {
            let tok = self
                .tokens
                .get(self.pos)
                .map(String::as_str)
                .ok_or_else(|| "unexpected end of s-expr".to_string())?;
            self.pos = self.pos.saturating_add(1);
            Ok(tok)
        }

        fn expect(&mut self, want: &str) -> Result<(), String> {
            let got = self.next()?;
            if got == want {
                Ok(())
            } else {
                Err(format!("expected `{want}`, got `{got}`"))
            }
        }

        fn expect_eof(&self) -> Result<(), String> {
            if let Some(tok) = self.peek() {
                Err(format!("trailing token `{tok}`"))
            } else {
                Ok(())
            }
        }

        fn int(&mut self) -> Result<i128, String> {
            let t = self.next()?;
            t.parse::<i128>().map_err(|e| format!("bad int `{t}`: {e}"))
        }

        fn nat(&mut self) -> Result<u32, String> {
            let t = self.next()?;
            t.parse::<u32>().map_err(|e| format!("bad nat `{t}`: {e}"))
        }

        fn idx(&mut self) -> Result<usize, String> {
            let t = self.next()?;
            t.parse::<usize>()
                .map_err(|e| format!("bad index `{t}`: {e}"))
        }

        fn term(&mut self) -> Result<Term, String> {
            self.expect("(")?;
            let tag = self.next()?.to_string();
            let t = match tag.as_str() {
                "c" => Term::Const(self.int()?),
                "v" => Term::Var(self.nat()?),
                "add" => Term::add(self.term()?, self.term()?),
                "sub" => Term::sub(self.term()?, self.term()?),
                "mul" => Term::mul(self.term()?, self.term()?),
                "tdiv" => Term::tdiv(self.term()?, self.term()?),
                "app" => {
                    let fn_id = self.nat()?;
                    let mut args = Vec::new();
                    while self.peek() != Some(")") {
                        args.push(self.term()?);
                    }
                    Term::App(fn_id, args)
                }
                other => return Err(format!("unknown term tag `{other}`")),
            };
            self.expect(")")?;
            Ok(t)
        }

        fn fact(&mut self) -> Result<Fact, String> {
            self.expect("(")?;
            let tag = self.next()?.to_string();
            let f = match tag.as_str() {
                "eq" => Fact::Eq(self.term()?, self.term()?),
                "ne" => Fact::Ne(self.term()?, self.term()?),
                "le" => Fact::Le(self.term()?, self.term()?),
                "lt" => Fact::Lt(self.term()?, self.term()?),
                "true" => Fact::BoolTrue(self.term()?),
                "false" => Fact::BoolFalse(self.term()?),
                other => return Err(format!("unknown fact tag `{other}`")),
            };
            self.expect(")")?;
            Ok(f)
        }

        fn proof(&mut self) -> Result<Proof, String> {
            self.expect("(")?;
            let tag = self.next()?.to_string();
            let p = match tag.as_str() {
                "given" => Proof::Given(self.idx()?),
                "refl" => Proof::Refl(self.term()?),
                "sym" => Proof::Sym(Box::new(self.proof()?)),
                "trans_eq" => Proof::TransEq(Box::new(self.proof()?), Box::new(self.proof()?)),
                "cong" => {
                    let fn_id = self.nat()?;
                    let mut args = Vec::new();
                    while self.peek() != Some(")") {
                        args.push(self.proof()?);
                    }
                    Proof::Cong { fn_id, args }
                }
                "subst" => Proof::Subst {
                    eq: Box::new(self.proof()?),
                    target: Box::new(self.proof()?),
                },
                "const_le" => Proof::ConstLe(self.int()?, self.int()?),
                "const_ne" => Proof::ConstNe(self.int()?, self.int()?),
                "eq_to_le" => Proof::EqToLe(Box::new(self.proof()?)),
                "lt_to_le_succ" => Proof::LtToLeSucc(Box::new(self.proof()?)),
                "le_succ_to_lt" => Proof::LeSuccToLt(Box::new(self.proof()?)),
                "lt_to_le" => Proof::LtToLe(Box::new(self.proof()?)),
                "le_ne_to_lt" | "le-ne-to-lt" => {
                    Proof::LeNeToLt(Box::new(self.proof()?), Box::new(self.proof()?))
                }
                "lt_to_ne" => Proof::LtToNe(Box::new(self.proof()?)),
                "ne_sym" => Proof::NeSym(Box::new(self.proof()?)),
                "trans_le" => Proof::TransLe(Box::new(self.proof()?), Box::new(self.proof()?)),
                "trans_lt_le" => Proof::TransLtLe(Box::new(self.proof()?), Box::new(self.proof()?)),
                "trans_le_lt" => Proof::TransLeLt(Box::new(self.proof()?), Box::new(self.proof()?)),
                "add_le" => Proof::AddLe(Box::new(self.proof()?), Box::new(self.proof()?)),
                "mul_const_le" => Proof::MulConstLe {
                    k: self.int()?,
                    inner: Box::new(self.proof()?),
                },
                "mul_non_neg_bounds" => Proof::MulNonNegBounds {
                    a_lo: Box::new(self.proof()?),
                    a_hi: Box::new(self.proof()?),
                    b_lo: Box::new(self.proof()?),
                    b_hi: Box::new(self.proof()?),
                },
                "mul_non_neg" => Proof::MulNonNeg {
                    a_lo: Box::new(self.proof()?),
                    b_lo: Box::new(self.proof()?),
                },
                "linear_norm" => Proof::LinearNorm(self.term()?, self.term()?),
                "tdiv_shrink" => Proof::TDivShrink {
                    a_pos: Box::new(self.proof()?),
                    b_ge2: Box::new(self.proof()?),
                },
                "tdiv_non_neg" => Proof::TDivNonNeg {
                    a_nn: Box::new(self.proof()?),
                    b_pos: Box::new(self.proof()?),
                },
                "contradiction_lt" => Proof::ContradictionLt {
                    p: Box::new(self.proof()?),
                    goal: self.fact()?,
                },
                "contradiction_eq_ne" => Proof::ContradictionEqNe {
                    p_eq: Box::new(self.proof()?),
                    p_ne: Box::new(self.proof()?),
                    goal: self.fact()?,
                },
                "contradiction_bool" => Proof::ContradictionBool {
                    p_t: Box::new(self.proof()?),
                    p_f: Box::new(self.proof()?),
                    goal: self.fact()?,
                },
                other => return Err(format!("unknown proof tag `{other}`")),
            };
            self.expect(")")?;
            Ok(p)
        }
    }
}

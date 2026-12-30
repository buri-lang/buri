import BuriKernel.Verification.ExhaustivenessSpec
import BuriKernel.Verification.ExhaustivenessProofs
import BuriKernel.Verification.CertSpec
import BuriKernel.Verification.CertProofs
import BuriKernel.Verification.DecisionSpec
import BuriKernel.Verification.DecisionProofs
import BuriKernel.Verification.RcIrSpec
import BuriKernel.Verification.RcIrProofs
import BuriKernel.Verification.LayoutSpec
import BuriKernel.Verification.LayoutProofs
import BuriKernel.Verification.LlvmAttrsSpec
import BuriKernel.Verification.LlvmAttrsProofs
import BuriKernel.Verification.AsmArm64Spec
import BuriKernel.Verification.AsmArm64Proofs
import BuriKernel.Verification.ConstevalSpec
import BuriKernel.Verification.ConstevalProofs
import BuriKernel.Verification.CrossingSpec
import BuriKernel.Verification.CrossingProofs
import BuriKernel.Verification.GraphSpec
import BuriKernel.Verification.GraphProofs
import BuriKernel.Verification.HashingSpec
import BuriKernel.Verification.HashingProofs
import BuriKernel.Verification.FuseSpec
import BuriKernel.Verification.FuseProofs
import BuriKernel.Verification.InlineSpec
import BuriKernel.Verification.InlineProofs
import BuriKernel.Verification.CodecsSpec
import BuriKernel.Verification.CodecsProofs
import BuriKernel.Verification.JsEscapeSpec
import BuriKernel.Verification.JsEscapeProofs
import BuriKernel.Verification.JsMangleSpec
import BuriKernel.Verification.JsMangleProofs
import BuriKernel.Verification.SvgAllowlistSpec
import BuriKernel.Verification.SvgAllowlistProofs
import BuriKernel.Verification.TailCallsSpec
import BuriKernel.Verification.TailCallsProofs
import BuriKernel.Verification.PathGuardSpec
import BuriKernel.Verification.PathGuardProofs
import BuriKernel.Verification.OpenTableSpec
import BuriKernel.Verification.OpenTableProofs
import BuriKernel.Verification.JsonSpec
import BuriKernel.Verification.JsonProofs
import BuriKernel.Verification.HttpServeSpec
import BuriKernel.Verification.HttpServeProofs
import BuriKernel.Verification.LspFramingSpec
import BuriKernel.Verification.LspFramingProofs
import BuriKernel.Verification.PolicySpec
import BuriKernel.Verification.PolicyProofs
import BuriKernel.Verification.CliArgsSpec
import BuriKernel.Verification.CliArgsProofs
import BuriKernel.Verification.Elf64Spec
import BuriKernel.Verification.Elf64Proofs
import BuriKernel.Verification.MachoArm64Spec
import BuriKernel.Verification.MachoArm64Proofs
import BuriKernel.Verification.IpcWireSpec
import BuriKernel.Verification.IpcWireProofs
import BuriKernel.Verification.ExeIdentitySpec
import BuriKernel.Verification.ExeIdentityProofs
import BuriKernel.Verification.PureHttpSpec
import BuriKernel.Verification.PureHttpProofs
import BuriKernel.Verification.PureInflateSpec
import BuriKernel.Verification.PureInflateProofs
import BuriKernel.Verification.PureLoaderSpec
import BuriKernel.Verification.PureLoaderProofs
import BuriKernel.Verification.PureRyuSpec
import BuriKernel.Verification.PureRyuProofs
import BuriKernel.Verification.ProcessSignalSpec
import BuriKernel.Verification.ProcessSignalProofs
import BuriKernel.Verification.AsmX8664Spec
import BuriKernel.Verification.AsmX8664Proofs
import BuriKernel.Verification.StencilPatchSpec
import BuriKernel.Verification.StencilPatchProofs
import BuriKernel.Verification.RegionMathSpec
import BuriKernel.Verification.RegionMathProofs
import BuriKernel.Verification.StencilAbiSpec
import BuriKernel.Verification.StencilAbiProofs
import BuriKernel.Verification.StencilObjectSpec
import BuriKernel.Verification.StencilObjectProofs
import BuriKernel.Verification.StencilCodecSpec
import BuriKernel.Verification.StencilCodecProofs
import BuriKernel.Verification.StencilExtractSpec
import BuriKernel.Verification.StencilExtractProofs
import BuriKernel.Verification.BuildImageSpec
import BuriKernel.Verification.BuildImageProofs
import BuriKernel.Verification.TapiScanSpec
import BuriKernel.Verification.TapiScanProofs
import BuriKernel.Verification.ArchiveIndexSpec
import BuriKernel.Verification.ArchiveIndexProofs
import BuriKernel.Verification.BuildGuardsSpec
import BuriKernel.Verification.BuildGuardsProofs
import BuriKernel.Verification.VerifyCoreSpec
import BuriKernel.Verification.VerifyCoreProofs
import BuriKernel.Verification.LoopBoundsSpec
import BuriKernel.Verification.LoopBoundsProofs
import BuriKernel.Verification.NarrowGuardSpec
import BuriKernel.Verification.NarrowGuardProofs
import BuriKernel.Verification.RcOptSpec
import BuriKernel.Verification.RcOptProofs
import BuriKernel.Verification.LlvmAliasSpec
import BuriKernel.Verification.LlvmAliasProofs
import BuriKernel.Verification.PureScalarsSpec
import BuriKernel.Verification.PureScalarsProofs
import BuriKernel.Verification.PureMemorySpec
import BuriKernel.Verification.PureMemoryProofs
import BuriKernel.Verification.VerifyVcSpec
import BuriKernel.Verification.VerifyVcProofs

/-!
# Proof Obligations for `buri-kernel`

`BuriKernel.lean` (generated on demand by Hax) imports this module, so
`lake build BuriKernel` type-checks every specification and proof below
against the freshly extracted Rust definitions in `BuriKernel.Extraction`.

- `BuriKernel.Verification.ExhaustivenessSpec` & `ExhaustivenessProofs`:
  soundness proofs directly on the Hax-extracted Rust exhaustiveness kernel.
- `BuriKernel.Verification.CertSpec` & `CertProofs`:
  soundness proofs directly on the Hax-extracted Rust type-certificate,
  integer-range, primitive-op, concreteness, purity/effect-isolation, and
  loop-continue checkers, plus first-principles core progress & preservation.
- `BuriKernel.Verification.DecisionSpec` & `DecisionProofs`:
  soundness and first-match-wins equivalence proofs directly on the
  Hax-extracted Rust decision-tree grouping kernel.
- `BuriKernel.Verification.RcIrSpec` & `RcIrProofs`:
  memory-safety (no UAF, no double-free, no freeing borrowed values) and
  zero-leak soundness proofs directly on the Hax-extracted Rust SSA IR
  ownership/RC verifier.
-/

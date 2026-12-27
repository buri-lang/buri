import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Path Guard Kernel

This file states the declarative path-safety specification for
`buri_kernel::path_guard`, which is called directly by `cli/` (mutation testing,
documentation examples, runtime source unpacking, LSP build-file navigation) and
`crates/project` (JSON Schema `$ref` local path resolution).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.path_guard

namespace BuriKernel.Verification.PathGuard

/-- Whether `byteVal` is forbidden anywhere in a repository-relative path:
    `\` (92), NUL `\0` (0), or `:` (58). -/
def IsForbiddenPathByte (byteVal : Nat) : Prop :=
  byteVal = 92 ∨ byteVal = 0 ∨ byteVal = 58

/-- Whether a byte list contains any forbidden path byte (`\`, `\0`, `:`). -/
def HasForbiddenPathByte (bytes : List Std.U8) : Prop :=
  ∃ b ∈ bytes, IsForbiddenPathByte b.val

/-- Whether `byteVal` is a backslash (`\`, 92) or NUL (`\0`, 0). -/
def IsBackslashOrNul (byteVal : Nat) : Prop :=
  byteVal = 92 ∨ byteVal = 0

/-- Whether a byte list contains a backslash (`\`) or NUL byte (`\0`). -/
def HasBackslashOrNul (bytes : List Std.U8) : Prop :=
  ∃ b ∈ bytes, IsBackslashOrNul b.val

/-- Splits a byte list on ASCII `/` (47), accumulating the current segment in
    reverse. Always produces at least one segment (e.g. `[] ↦ [[]]`). -/
def splitSlashAux (acc : List Std.U8) : List Std.U8 → List (List Std.U8)
  | [] => [acc.reverse]
  | b :: rest =>
    if b.val = 47 then
      acc.reverse :: splitSlashAux [] rest
    else
      splitSlashAux (b :: acc) rest

/-- Splits a byte list into `/`-delimited path segments. -/
def splitSlash (bytes : List Std.U8) : List (List Std.U8) :=
  splitSlashAux [] bytes

/-- A path segment is valid iff it is non-empty and is neither `.` nor `..`. -/
def IsValidPathSegment (seg : List Std.U8) : Prop :=
  seg ≠ [] ∧ seg ≠ [46#u8] ∧ seg ≠ [46#u8, 46#u8]

/-- Signed directory-depth change of a single path segment:
    empty or `.` is `0`, `..` is `-1`, and any normal segment is `+1`. -/
def segmentDepthDelta (seg : List Std.U8) : Int :=
  if seg = [] ∨ seg = [46#u8] then 0
  else if seg = [46#u8, 46#u8] then -1
  else 1

/-- Net directory depth after traversing a list of path segments from root `0`. -/
def prefixDepth : List (List Std.U8) → Int
  | [] => 0
  | seg :: rest => segmentDepthDelta seg + prefixDepth rest

/-- Complete declarative specification of a safe repository-relative path:
    non-empty, no leading `/`, no forbidden bytes (`\`, `\0`, `:`), and every
    `/`-delimited segment is non-empty and neither `.` nor `..`. -/
def SafeRelativePathSpec (bytes : List Std.U8) : Prop :=
  bytes ≠ [] ∧
  (∀ (hNonEmpty : 0 < bytes.length), (bytes[0]'hNonEmpty).val ≠ 47) ∧
  (∀ b ∈ bytes, ¬ IsForbiddenPathByte b.val) ∧
  (∀ seg ∈ splitSlash bytes, IsValidPathSegment seg)

/-- Complete declarative specification of a safe POSIX-style repository-relative
    path (allowing `:` as in RFC 3986 relative references): non-empty, no
    leading `/`, no backslash (`\`) or NUL (`\0`) bytes, and every `/`-delimited
    segment is non-empty and neither `.` nor `..`. -/
def SafePosixRelativePathSpec (bytes : List Std.U8) : Prop :=
  bytes ≠ [] ∧
  (∀ (hNonEmpty : 0 < bytes.length), (bytes[0]'hNonEmpty).val ≠ 47) ∧
  (∀ b ∈ bytes, ¬ IsBackslashOrNul b.val) ∧
  (∀ seg ∈ splitSlash bytes, IsValidPathSegment seg)

end BuriKernel.Verification.PathGuard

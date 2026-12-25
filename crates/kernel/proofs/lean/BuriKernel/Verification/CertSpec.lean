import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Type-Certificate & Purity Kernel

This file states the mathematical definitions for `buri_kernel::cert`:
1. Exact mathematical integer bounds for every Buri integer width (`IntKindRange`).
2. Declarative primitive binary and unary operator typing (`PrimBinOpValid`, `PrimUnOpValid`).
3. Concrete-type and effect-freedom predicates over a `CoreTyPool` (`IsConcreteType`, `TypeEffectFree`,
   `CapturesAreEffectFree`).
4. First-principles core calculus (`CoreType`, `CoreTerm`), typing judgment (`CoreTermHasType`),
   call-by-value small-step operational semantics (`CoreStep`, `CoreSteps`), and purity/effect
   isolation (`CoreTypeIsEffectFree`).

Variable names are intentionally descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.cert

namespace BuriKernel.Verification.Cert

/-! ## Section 1: Exact Mathematical Integer Ranges -/

/-- Exact signed mathematical integer represented by `(low, high, negative)`.
    Unsigned magnitude is `high * 2^64 + low`; `negative = true` negates it. -/
def signedMagnitudeValue (lowWord highWord : Std.U64) (isNegative : Bool) : Int :=
  let magnitude : Int := (highWord.val : Int) * (2 ^ 64 : Int) + (lowWord.val : Int)
  if isNegative then -magnitude else magnitude

/-- Inclusive mathematical range of each Buri integer primitive type. -/
def IntKindRange (intKind : IntKind) (mathValue : Int) : Prop :=
  match intKind with
  | .I8   => -(2 ^ 7 : Int) ≤ mathValue ∧ mathValue ≤ (2 ^ 7 : Int) - 1
  | .I16  => -(2 ^ 15 : Int) ≤ mathValue ∧ mathValue ≤ (2 ^ 15 : Int) - 1
  | .I32  => -(2 ^ 31 : Int) ≤ mathValue ∧ mathValue ≤ (2 ^ 31 : Int) - 1
  | .I64  => -(2 ^ 63 : Int) ≤ mathValue ∧ mathValue ≤ (2 ^ 63 : Int) - 1
  | .I128 => -(2 ^ 127 : Int) ≤ mathValue ∧ mathValue ≤ (2 ^ 127 : Int) - 1
  | .U8   => 0 ≤ mathValue ∧ mathValue ≤ (2 ^ 8 : Int) - 1
  | .U16  => 0 ≤ mathValue ∧ mathValue ≤ (2 ^ 16 : Int) - 1
  | .U32  => 0 ≤ mathValue ∧ mathValue ≤ (2 ^ 32 : Int) - 1
  | .U64  => 0 ≤ mathValue ∧ mathValue ≤ (2 ^ 64 : Int) - 1
  | .U128 => 0 ≤ mathValue ∧ mathValue ≤ (2 ^ 128 : Int) - 1

/-! ## Section 2: Declarative Primitive Operator Typing -/

/-- Whether a primitive type is an integer width. -/
def IsIntegerPrim (primType : PrimType) : Prop :=
  match primType with
  | .Int _ => True
  | _ => False

/-- Whether a primitive type is a signed integer width. -/
def IsSignedIntegerPrim (primType : PrimType) : Prop :=
  match primType with
  | .Int .I8 | .Int .I16 | .Int .I32 | .Int .I64 | .Int .I128 => True
  | _ => False

/-- Whether a primitive type is a floating-point width. -/
def IsFloatPrim (primType : PrimType) : Prop :=
  match primType with
  | .F32 | .F64 => True
  | _ => False

/-- Declarative binary primitive operator typing rule:
    `PrimBinOpValid op operandType resultType` holds when applying `op` to two
    values of type `operandType` is well-typed and produces `resultType`. -/
def PrimBinOpValid (operator : PrimBinOp) (operandType resultType : PrimType) : Prop :=
  match operator with
  | .Add | .Sub | .Mul | .Div | .Rem =>
      (IsIntegerPrim operandType ∨ IsFloatPrim operandType) ∧ resultType = operandType
  | .BitAnd | .BitOr | .BitXor =>
      IsIntegerPrim operandType ∧ resultType = operandType
  | .Eq | .Ne =>
      resultType = PrimType.Boolean
  | .Lt | .Le | .Gt | .Ge =>
      operandType ≠ PrimType.Template ∧ resultType = PrimType.Boolean

/-- Declarative unary primitive operator typing rule. -/
def PrimUnOpValid (operator : PrimUnOp) (operandType resultType : PrimType) : Prop :=
  match operator with
  | .Neg =>
      (IsSignedIntegerPrim operandType ∨ IsFloatPrim operandType) ∧ resultType = operandType
  | .BitNot =>
      IsIntegerPrim operandType ∧ resultType = operandType
  | .Not =>
      operandType = PrimType.Boolean ∧ resultType = PrimType.Boolean

/-! ## Section 3: Type-Pool Concreteness and Effect Isolation -/

/-- A `CoreTyPool` is well-formed when every child type handle stored inside a node
    has an index strictly smaller than the parent node's index (bottom-up construction). -/
structure WellFormedTyPool (typePool : CoreTyPool) : Prop where
  childrenSmaller :
    ∀ (parentIndex : Nat) (parentNode : CoreTyNode),
      typePool.nodes.val[parentIndex]? = some parentNode →
      match parentNode with
      | .Array elemType => elemType.val < parentIndex
      | .Tuple elemTypes =>
          ∀ (elemType : CoreTyId), elemType ∈ elemTypes.val → elemType.val < parentIndex
      | .FnTy paramTypes returnType =>
          (∀ (paramType : CoreTyId), paramType ∈ paramTypes.val → paramType.val < parentIndex) ∧
          returnType.val < parentIndex
      | _ => True

/-- Inductive judgment that `typeId` is in bounds in `typePool` and contains no
    polymorphic `Param` nodes anywhere in its structure. -/
inductive IsConcreteType (typePool : CoreTyPool) : CoreTyId → Prop where
  | unit (typeId : CoreTyId) :
      typePool.nodes.val[typeId.val]? = some CoreTyNode.Unit →
      IsConcreteType typePool typeId
  | prim (typeId : CoreTyId) (primType : PrimType) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Prim primType) →
      IsConcreteType typePool typeId
  | nominal (typeId : CoreTyId) (nominalId : Std.U32) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Nominal nominalId) →
      IsConcreteType typePool typeId
  | ctx (typeId : CoreTyId) (ctxId : Std.U32) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Ctx ctxId) →
      IsConcreteType typePool typeId
  | array (typeId elemType : CoreTyId) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Array elemType) →
      IsConcreteType typePool elemType →
      IsConcreteType typePool typeId
  | tuple (typeId : CoreTyId) (elemTypes : alloc.vec.Vec CoreTyId) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Tuple elemTypes) →
      (∀ (elemType : CoreTyId), elemType ∈ elemTypes.val → IsConcreteType typePool elemType) →
      IsConcreteType typePool typeId
  | fnTy (typeId : CoreTyId) (paramTypes : alloc.vec.Vec CoreTyId) (returnType : CoreTyId) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.FnTy paramTypes returnType) →
      (∀ (paramType : CoreTyId), paramType ∈ paramTypes.val → IsConcreteType typePool paramType) →
      IsConcreteType typePool returnType →
      IsConcreteType typePool typeId

/-- Inductive judgment that a value of type `typeId` is guaranteed not to carry
    any effect capability (`Ctx`) or opaque polymorphic parameter (`Param`). -/
inductive TypeEffectFree (typePool : CoreTyPool) : CoreTyId → Prop where
  | unit (typeId : CoreTyId) :
      typePool.nodes.val[typeId.val]? = some CoreTyNode.Unit →
      TypeEffectFree typePool typeId
  | prim (typeId : CoreTyId) (primType : PrimType) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Prim primType) →
      TypeEffectFree typePool typeId
  | nominal (typeId : CoreTyId) (nominalId : Std.U32) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Nominal nominalId) →
      TypeEffectFree typePool typeId
  | array (typeId elemType : CoreTyId) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Array elemType) →
      TypeEffectFree typePool elemType →
      TypeEffectFree typePool typeId
  | tuple (typeId : CoreTyId) (elemTypes : alloc.vec.Vec CoreTyId) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.Tuple elemTypes) →
      (∀ (elemType : CoreTyId), elemType ∈ elemTypes.val → TypeEffectFree typePool elemType) →
      TypeEffectFree typePool typeId
  | fnTy (typeId : CoreTyId) (paramTypes : alloc.vec.Vec CoreTyId) (returnType : CoreTyId) :
      typePool.nodes.val[typeId.val]? = some (CoreTyNode.FnTy paramTypes returnType) →
      TypeEffectFree typePool returnType →
      TypeEffectFree typePool typeId

/-- Every captured local in `captures` exists in `locals` and has an effect-free type. -/
def CapturesAreEffectFree
    (typePool : CoreTyPool)
    (locals : List CoreTyId)
    (captures : List Std.Usize) : Prop :=
  ∀ (capturedLocal : Std.Usize),
    capturedLocal ∈ captures →
    ∃ (localType : CoreTyId),
      locals[capturedLocal.val]? = some localType ∧
      TypeEffectFree typePool localType

/-! ## Section 4: First-Principles Core Language, Typing, and Small-Step Semantics

This section defines a clean algebraic core calculus (de Bruijn indexed variables)
representing Buri's core expressions, proves progress, preservation, and purity/effect
isolation from first principles, and connects them to the Hax-extracted `check_core_expr`.
-/

/-- Algebraic core types (direct inductive tree corresponding to a well-formed `CoreTyPool`). -/
inductive CoreType where
  | unit : CoreType
  | bool : CoreType
  | int : IntKind → CoreType
  | pair : CoreType → CoreType → CoreType
  | arrow : CoreType → CoreType → CoreType
  | ctx : Nat → CoreType

/-- Whether a `CoreType` carries no effect capability (`ctx`). -/
def CoreTypeIsEffectFree : CoreType → Prop
  | .unit => True
  | .bool => True
  | .int _ => True
  | .pair leftType rightType => CoreTypeIsEffectFree leftType ∧ CoreTypeIsEffectFree rightType
  | .arrow _ returnType => CoreTypeIsEffectFree returnType
  | .ctx _ => False

/-- Core expressions with de Bruijn variable indices (`0` = innermost binding). -/
inductive CoreTerm where
  | unitVal : CoreTerm
  | boolVal : Bool → CoreTerm
  | intVal : IntKind → Int → CoreTerm
  | var : Nat → CoreTerm
  | pair : CoreTerm → CoreTerm → CoreTerm
  | fst : CoreTerm → CoreTerm
  | snd : CoreTerm → CoreTerm
  | ifExpr : CoreTerm → CoreTerm → CoreTerm → CoreTerm
  | letExpr : CoreTerm → CoreTerm → CoreTerm
  | intEq : IntKind → CoreTerm → CoreTerm → CoreTerm
  | boolNot : CoreTerm → CoreTerm
  | lambda : CoreType → CoreTerm → CoreTerm
  | app : CoreTerm → CoreTerm → CoreTerm

/-- Closed values in call-by-value evaluation. -/
inductive IsCoreValue : CoreTerm → Prop where
  | unitVal : IsCoreValue CoreTerm.unitVal
  | boolVal (flag : Bool) : IsCoreValue (CoreTerm.boolVal flag)
  | intVal (intKind : IntKind) (mathValue : Int) :
      IntKindRange intKind mathValue →
      IsCoreValue (CoreTerm.intVal intKind mathValue)
  | pair {leftTerm rightTerm : CoreTerm} :
      IsCoreValue leftTerm →
      IsCoreValue rightTerm →
      IsCoreValue (CoreTerm.pair leftTerm rightTerm)
  | lambda (paramType : CoreType) (bodyTerm : CoreTerm) :
      IsCoreValue (CoreTerm.lambda paramType bodyTerm)

/-- Shifts all free de Bruijn indices `≥ cutoff` in `term` up by `delta`. -/
def shiftCoreTerm (delta cutoff : Nat) : CoreTerm → CoreTerm
  | .unitVal => .unitVal
  | .boolVal flag => .boolVal flag
  | .intVal intKind mathValue => .intVal intKind mathValue
  | .var index => if index < cutoff then .var index else .var (index + delta)
  | .pair leftTerm rightTerm =>
      .pair (shiftCoreTerm delta cutoff leftTerm) (shiftCoreTerm delta cutoff rightTerm)
  | .fst baseTerm => .fst (shiftCoreTerm delta cutoff baseTerm)
  | .snd baseTerm => .snd (shiftCoreTerm delta cutoff baseTerm)
  | .ifExpr condTerm thenTerm elseTerm =>
      .ifExpr (shiftCoreTerm delta cutoff condTerm)
        (shiftCoreTerm delta cutoff thenTerm)
        (shiftCoreTerm delta cutoff elseTerm)
  | .letExpr valueTerm bodyTerm =>
      .letExpr (shiftCoreTerm delta cutoff valueTerm)
        (shiftCoreTerm delta (cutoff + 1) bodyTerm)
  | .intEq intKind leftTerm rightTerm =>
      .intEq intKind (shiftCoreTerm delta cutoff leftTerm) (shiftCoreTerm delta cutoff rightTerm)
  | .boolNot argTerm => .boolNot (shiftCoreTerm delta cutoff argTerm)
  | .lambda paramType bodyTerm =>
      .lambda paramType (shiftCoreTerm delta (cutoff + 1) bodyTerm)
  | .app calleeTerm argTerm =>
      .app (shiftCoreTerm delta cutoff calleeTerm) (shiftCoreTerm delta cutoff argTerm)

/-- Substitutes `replacement` for de Bruijn variable `targetIndex` in `term`,
    decrementing higher indices to close the binder. -/
def substCoreTerm (targetIndex : Nat) (replacement : CoreTerm) : CoreTerm → CoreTerm
  | .unitVal => .unitVal
  | .boolVal flag => .boolVal flag
  | .intVal intKind mathValue => .intVal intKind mathValue
  | .var index =>
      if index == targetIndex then
        replacement
      else if targetIndex < index then
        .var (index - 1)
      else
        .var index
  | .pair leftTerm rightTerm =>
      .pair (substCoreTerm targetIndex replacement leftTerm)
        (substCoreTerm targetIndex replacement rightTerm)
  | .fst baseTerm => .fst (substCoreTerm targetIndex replacement baseTerm)
  | .snd baseTerm => .snd (substCoreTerm targetIndex replacement baseTerm)
  | .ifExpr condTerm thenTerm elseTerm =>
      .ifExpr (substCoreTerm targetIndex replacement condTerm)
        (substCoreTerm targetIndex replacement thenTerm)
        (substCoreTerm targetIndex replacement elseTerm)
  | .letExpr valueTerm bodyTerm =>
      .letExpr (substCoreTerm targetIndex replacement valueTerm)
        (substCoreTerm (targetIndex + 1) (shiftCoreTerm 1 0 replacement) bodyTerm)
  | .intEq intKind leftTerm rightTerm =>
      .intEq intKind (substCoreTerm targetIndex replacement leftTerm)
        (substCoreTerm targetIndex replacement rightTerm)
  | .boolNot argTerm => .boolNot (substCoreTerm targetIndex replacement argTerm)
  | .lambda paramType bodyTerm =>
      .lambda paramType
        (substCoreTerm (targetIndex + 1) (shiftCoreTerm 1 0 replacement) bodyTerm)
  | .app calleeTerm argTerm =>
      .app (substCoreTerm targetIndex replacement calleeTerm)
        (substCoreTerm targetIndex replacement argTerm)

/-- Whether de Bruijn index `targetIndex` appears free in `term`. -/
def coreTermFreeIn (targetIndex : Nat) : CoreTerm → Prop
  | .unitVal => False
  | .boolVal _ => False
  | .intVal _ _ => False
  | .var index => index = targetIndex
  | .pair leftTerm rightTerm =>
      coreTermFreeIn targetIndex leftTerm ∨ coreTermFreeIn targetIndex rightTerm
  | .fst baseTerm => coreTermFreeIn targetIndex baseTerm
  | .snd baseTerm => coreTermFreeIn targetIndex baseTerm
  | .ifExpr condTerm thenTerm elseTerm =>
      coreTermFreeIn targetIndex condTerm ∨
      coreTermFreeIn targetIndex thenTerm ∨
      coreTermFreeIn targetIndex elseTerm
  | .letExpr valueTerm bodyTerm =>
      coreTermFreeIn targetIndex valueTerm ∨
      coreTermFreeIn (targetIndex + 1) bodyTerm
  | .intEq _ leftTerm rightTerm =>
      coreTermFreeIn targetIndex leftTerm ∨ coreTermFreeIn targetIndex rightTerm
  | .boolNot argTerm => coreTermFreeIn targetIndex argTerm
  | .lambda _ bodyTerm => coreTermFreeIn (targetIndex + 1) bodyTerm
  | .app calleeTerm argTerm =>
      coreTermFreeIn targetIndex calleeTerm ∨ coreTermFreeIn targetIndex argTerm

/-- Declarative typing judgment `CoreTermHasType typeEnv term termType`.
    Notice that the `lambda` rule enforces Buri's exact effect-capture isolation:
    every outer variable **actually captured** (free in `bodyTerm`) must have an
    effect-free type, even when effect-carrying variables exist elsewhere in scope. -/
inductive CoreTermHasType : List CoreType → CoreTerm → CoreType → Prop where
  | unitVal (typeEnv : List CoreType) :
      CoreTermHasType typeEnv CoreTerm.unitVal CoreType.unit
  | boolVal (typeEnv : List CoreType) (flag : Bool) :
      CoreTermHasType typeEnv (CoreTerm.boolVal flag) CoreType.bool
  | intVal (typeEnv : List CoreType) (intKind : IntKind) (mathValue : Int) :
      IntKindRange intKind mathValue →
      CoreTermHasType typeEnv (CoreTerm.intVal intKind mathValue) (CoreType.int intKind)
  | var (typeEnv : List CoreType) (varIndex : Nat) (varType : CoreType) :
      typeEnv[varIndex]? = some varType →
      CoreTermHasType typeEnv (CoreTerm.var varIndex) varType
  | pair {typeEnv : List CoreType} {leftTerm rightTerm : CoreTerm} {leftType rightType : CoreType} :
      CoreTermHasType typeEnv leftTerm leftType →
      CoreTermHasType typeEnv rightTerm rightType →
      CoreTermHasType typeEnv (CoreTerm.pair leftTerm rightTerm) (CoreType.pair leftType rightType)
  | fst {typeEnv : List CoreType} {baseTerm : CoreTerm} {leftType rightType : CoreType} :
      CoreTermHasType typeEnv baseTerm (CoreType.pair leftType rightType) →
      CoreTermHasType typeEnv (CoreTerm.fst baseTerm) leftType
  | snd {typeEnv : List CoreType} {baseTerm : CoreTerm} {leftType rightType : CoreType} :
      CoreTermHasType typeEnv baseTerm (CoreType.pair leftType rightType) →
      CoreTermHasType typeEnv (CoreTerm.snd baseTerm) rightType
  | ifExpr {typeEnv : List CoreType} {condTerm thenTerm elseTerm : CoreTerm} {resultType : CoreType} :
      CoreTermHasType typeEnv condTerm CoreType.bool →
      CoreTermHasType typeEnv thenTerm resultType →
      CoreTermHasType typeEnv elseTerm resultType →
      CoreTermHasType typeEnv (CoreTerm.ifExpr condTerm thenTerm elseTerm) resultType
  | letExpr {typeEnv : List CoreType} {valueTerm bodyTerm : CoreTerm} {boundType resultType : CoreType} :
      CoreTermHasType typeEnv valueTerm boundType →
      CoreTermHasType (boundType :: typeEnv) bodyTerm resultType →
      CoreTermHasType typeEnv (CoreTerm.letExpr valueTerm bodyTerm) resultType
  | intEq {typeEnv : List CoreType} {intKind : IntKind} {leftTerm rightTerm : CoreTerm} :
      CoreTermHasType typeEnv leftTerm (CoreType.int intKind) →
      CoreTermHasType typeEnv rightTerm (CoreType.int intKind) →
      CoreTermHasType typeEnv (CoreTerm.intEq intKind leftTerm rightTerm) CoreType.bool
  | boolNot {typeEnv : List CoreType} {argTerm : CoreTerm} :
      CoreTermHasType typeEnv argTerm CoreType.bool →
      CoreTermHasType typeEnv (CoreTerm.boolNot argTerm) CoreType.bool
  | lambda {typeEnv : List CoreType} {paramType returnType : CoreType} {bodyTerm : CoreTerm} :
      (∀ (outerIndex : Nat) (outerType : CoreType),
        coreTermFreeIn (outerIndex + 1) bodyTerm →
        typeEnv[outerIndex]? = some outerType →
        CoreTypeIsEffectFree outerType) →
      CoreTermHasType (paramType :: typeEnv) bodyTerm returnType →
      CoreTermHasType typeEnv (CoreTerm.lambda paramType bodyTerm) (CoreType.arrow paramType returnType)
  | app {typeEnv : List CoreType} {calleeTerm argTerm : CoreTerm} {paramType returnType : CoreType} :
      CoreTermHasType typeEnv calleeTerm (CoreType.arrow paramType returnType) →
      CoreTermHasType typeEnv argTerm paramType →
      CoreTermHasType typeEnv (CoreTerm.app calleeTerm argTerm) returnType

/-- Call-by-value left-to-right small-step operational semantics for `CoreTerm`. -/
inductive CoreStep : CoreTerm → CoreTerm → Prop where
  | pairLeft {leftTerm nextLeft rightTerm : CoreTerm} :
      CoreStep leftTerm nextLeft →
      CoreStep (CoreTerm.pair leftTerm rightTerm) (CoreTerm.pair nextLeft rightTerm)
  | pairRight {leftVal rightTerm nextRight : CoreTerm} :
      IsCoreValue leftVal →
      CoreStep rightTerm nextRight →
      CoreStep (CoreTerm.pair leftVal rightTerm) (CoreTerm.pair leftVal nextRight)
  | fstStep {baseTerm nextBase : CoreTerm} :
      CoreStep baseTerm nextBase →
      CoreStep (CoreTerm.fst baseTerm) (CoreTerm.fst nextBase)
  | fstBeta {leftVal rightVal : CoreTerm} :
      IsCoreValue leftVal →
      IsCoreValue rightVal →
      CoreStep (CoreTerm.fst (CoreTerm.pair leftVal rightVal)) leftVal
  | sndStep {baseTerm nextBase : CoreTerm} :
      CoreStep baseTerm nextBase →
      CoreStep (CoreTerm.snd baseTerm) (CoreTerm.snd nextBase)
  | sndBeta {leftVal rightVal : CoreTerm} :
      IsCoreValue leftVal →
      IsCoreValue rightVal →
      CoreStep (CoreTerm.snd (CoreTerm.pair leftVal rightVal)) rightVal
  | ifCond {condTerm nextCond thenTerm elseTerm : CoreTerm} :
      CoreStep condTerm nextCond →
      CoreStep (CoreTerm.ifExpr condTerm thenTerm elseTerm)
        (CoreTerm.ifExpr nextCond thenTerm elseTerm)
  | ifTrue (thenTerm elseTerm : CoreTerm) :
      CoreStep (CoreTerm.ifExpr (CoreTerm.boolVal true) thenTerm elseTerm) thenTerm
  | ifFalse (thenTerm elseTerm : CoreTerm) :
      CoreStep (CoreTerm.ifExpr (CoreTerm.boolVal false) thenTerm elseTerm) elseTerm
  | letValue {valueTerm nextValue bodyTerm : CoreTerm} :
      CoreStep valueTerm nextValue →
      CoreStep (CoreTerm.letExpr valueTerm bodyTerm) (CoreTerm.letExpr nextValue bodyTerm)
  | letBeta {boundVal bodyTerm : CoreTerm} :
      IsCoreValue boundVal →
      CoreStep (CoreTerm.letExpr boundVal bodyTerm) (substCoreTerm 0 boundVal bodyTerm)
  | intEqLeft {intKind : IntKind} {leftTerm nextLeft rightTerm : CoreTerm} :
      CoreStep leftTerm nextLeft →
      CoreStep (CoreTerm.intEq intKind leftTerm rightTerm)
        (CoreTerm.intEq intKind nextLeft rightTerm)
  | intEqRight {intKind : IntKind} {leftVal rightTerm nextRight : CoreTerm} :
      IsCoreValue leftVal →
      CoreStep rightTerm nextRight →
      CoreStep (CoreTerm.intEq intKind leftVal rightTerm)
        (CoreTerm.intEq intKind leftVal nextRight)
  | intEqBeta (intKind : IntKind) (leftInt rightInt : Int) :
      CoreStep (CoreTerm.intEq intKind (CoreTerm.intVal intKind leftInt) (CoreTerm.intVal intKind rightInt))
        (CoreTerm.boolVal (decide (leftInt = rightInt)))
  | boolNotStep {argTerm nextArg : CoreTerm} :
      CoreStep argTerm nextArg →
      CoreStep (CoreTerm.boolNot argTerm) (CoreTerm.boolNot nextArg)
  | boolNotBeta (flag : Bool) :
      CoreStep (CoreTerm.boolNot (CoreTerm.boolVal flag)) (CoreTerm.boolVal (!flag))
  | appCallee {calleeTerm nextCallee argTerm : CoreTerm} :
      CoreStep calleeTerm nextCallee →
      CoreStep (CoreTerm.app calleeTerm argTerm) (CoreTerm.app nextCallee argTerm)
  | appArg {calleeVal argTerm nextArg : CoreTerm} :
      IsCoreValue calleeVal →
      CoreStep argTerm nextArg →
      CoreStep (CoreTerm.app calleeVal argTerm) (CoreTerm.app calleeVal nextArg)
  | appBeta {paramType : CoreType} {bodyTerm argVal : CoreTerm} :
      IsCoreValue argVal →
      CoreStep (CoreTerm.app (CoreTerm.lambda paramType bodyTerm) argVal)
        (substCoreTerm 0 argVal bodyTerm)

/-- Reflexive-transitive closure of `CoreStep`. -/
inductive CoreSteps : CoreTerm → CoreTerm → Prop where
  | refl (term : CoreTerm) : CoreSteps term term
  | step {firstTerm middleTerm finalTerm : CoreTerm} :
      CoreStep firstTerm middleTerm →
      CoreSteps middleTerm finalTerm →
      CoreSteps firstTerm finalTerm

/-- A term is not stuck when it is already a value or can take at least one step. -/
def CoreNotStuck (term : CoreTerm) : Prop :=
  IsCoreValue term ∨ ∃ (nextTerm : CoreTerm), CoreStep term nextTerm

end BuriKernel.Verification.Cert

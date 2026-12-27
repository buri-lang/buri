import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's SVG Icon Allowlist Kernel

This file states the exact declarative allowlist specifications for
`buri_kernel::svg_allowlist`, which is called directly by
`crates/semantics/src/compiler/semantics/icons.rs`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.svg_allowlist

namespace BuriKernel.Verification.SvgAllowlist

/-- Helper converting an ASCII `String` literal to its `List Std.U8` bytes. -/
def asciiBytes (s : String) : List Std.U8 :=
  s.toUTF8.toList.map (fun b => UScalar.mk (BitVec.ofNat 8 b.toNat))

/-- The exact 9 SVG element names allowed inside a decorative icon. -/
def AllowedSvgTags : List (List Std.U8) :=
  [ [115#u8, 118#u8, 103#u8],                                              -- "svg"
    [103#u8],                                                              -- "g"
    [112#u8, 97#u8, 116#u8, 104#u8],                                       -- "path"
    [114#u8, 101#u8, 99#u8, 116#u8],                                       -- "rect"
    [99#u8, 105#u8, 114#u8, 99#u8, 108#u8, 101#u8],                        -- "circle"
    [101#u8, 108#u8, 108#u8, 105#u8, 112#u8, 115#u8, 101#u8],              -- "ellipse"
    [108#u8, 105#u8, 110#u8, 101#u8],                                      -- "line"
    [112#u8, 111#u8, 108#u8, 121#u8, 108#u8, 105#u8, 110#u8, 101#u8],      -- "polyline"
    [112#u8, 111#u8, 108#u8, 121#u8, 103#u8, 111#u8, 110#u8]               -- "polygon"
  ]

/-- Exact specification for `is_allowed_svg_tag`: membership in the 9 allowed
    SVG tags. -/
def AllowedSvgTagSpec (bytes : List Std.U8) : Prop :=
  bytes ∈ AllowedSvgTags

/-- The exact 26 SVG attribute names allowed inside a decorative icon. -/
def AllowedSvgAttrs : List (List Std.U8) :=
  [ [120#u8, 109#u8, 108#u8, 110#u8, 115#u8],                              -- "xmlns"
    [118#u8, 105#u8, 101#u8, 119#u8, 66#u8, 111#u8, 120#u8],               -- "viewBox"
    [119#u8, 105#u8, 100#u8, 116#u8, 104#u8],                              -- "width"
    [104#u8, 101#u8, 105#u8, 103#u8, 104#u8, 116#u8],                      -- "height"
    [102#u8, 105#u8, 108#u8, 108#u8],                                      -- "fill"
    [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8],                      -- "stroke"
    [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 119#u8, 105#u8,
     100#u8, 116#u8, 104#u8],                                              -- "stroke-width"
    [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 108#u8, 105#u8,
     110#u8, 101#u8, 99#u8, 97#u8, 112#u8],                                -- "stroke-linecap"
    [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 108#u8, 105#u8,
     110#u8, 101#u8, 106#u8, 111#u8, 105#u8, 110#u8],                      -- "stroke-linejoin"
    [111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8],                -- "opacity"
    [102#u8, 105#u8, 108#u8, 108#u8, 45#u8, 111#u8, 112#u8, 97#u8, 99#u8,
     105#u8, 116#u8, 121#u8],                                              -- "fill-opacity"
    [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 111#u8, 112#u8,
     97#u8, 99#u8, 105#u8, 116#u8, 121#u8],                                -- "stroke-opacity"
    [116#u8, 114#u8, 97#u8, 110#u8, 115#u8, 102#u8, 111#u8, 114#u8, 109#u8], -- "transform"
    [100#u8],                                                              -- "d"
    [112#u8, 111#u8, 105#u8, 110#u8, 116#u8, 115#u8],                      -- "points"
    [120#u8],                                                              -- "x"
    [121#u8],                                                              -- "y"
    [120#u8, 49#u8],                                                       -- "x1"
    [121#u8, 49#u8],                                                       -- "y1"
    [120#u8, 50#u8],                                                       -- "x2"
    [121#u8, 50#u8],                                                       -- "y2"
    [99#u8, 120#u8],                                                       -- "cx"
    [99#u8, 121#u8],                                                       -- "cy"
    [114#u8],                                                              -- "r"
    [114#u8, 120#u8],                                                      -- "rx"
    [114#u8, 121#u8]                                                       -- "ry"
  ]

/-- Exact specification for `is_allowed_svg_attr`: membership in the 26 allowed
    SVG attributes. -/
def AllowedSvgAttrSpec (bytes : List Std.U8) : Prop :=
  bytes ∈ AllowedSvgAttrs

end BuriKernel.Verification.SvgAllowlist

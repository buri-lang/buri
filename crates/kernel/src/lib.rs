#![forbid(unsafe_code)]

//! Pure, zero-dependency verification kernels extracted to Lean 4 via Hax.

pub mod asm_arm64;
pub mod asm_x86_64;
pub mod cert;
pub mod cli_args;
pub mod codecs;
pub mod consteval;
pub mod crossing;
pub mod decision;
pub mod elf64;
pub mod exe_identity;
pub mod exhaustiveness;
pub mod fuse;
pub mod graph;
pub mod hashing;
pub mod http_serve;
pub mod inline;
pub mod ipc_wire;
pub mod js_escape;
pub mod js_mangle;
pub mod json;
pub mod layout;
pub mod llvm_attrs;
pub mod lsp_framing;
pub mod macho_arm64;
pub mod open_table;
pub mod path_guard;
pub mod policy;
pub mod process_signal;
#[path = "../../../cli/runtime/pure_http.rs"]
pub mod pure_http;
#[path = "../../../cli/runtime/pure_inflate.rs"]
pub mod pure_inflate;
#[path = "../../../cli/runtime/pure_ryu.rs"]
pub mod pure_ryu;
pub mod rc_ir;
pub mod region_math;
pub mod stencil_abi;
pub mod stencil_codec;
pub mod stencil_extract;
pub mod stencil_object;
pub mod stencil_patch;
pub mod svg_allowlist;
pub mod tail_calls;

//! # Wasbi — A lightweight WebAssembly interpreter
//!
//! ## Stable API
//!
//! The following modules form the stable public API:
//! - [`config`] — Engine configuration
//! - [`engine`] — Shared execution engine
//! - [`module`] — Decoded and validated WASM modules
//! - [`instance`] — Running WASM instances
//! - [`linker`] — Host function registration (includes re-exported linker utilities)
//! - [`prelude`] — Convenience re-exports
//!
//! ## Internal Modules
//!
//! The following modules are exported for backward compatibility and advanced use.
//! Their APIs may change between minor versions:
//! - [`decoder`] — Low-level binary decoder
//! - [`validator`] — Low-level validator
//! - [`runtime`] — Low-level runtime types (`WasmInstance`, `ExecResult`)
//! - [`types`] — Value types, error types, index types
//! - [`store`] — Cross-instance state sharing utilities
//! - [`instance_utils`] — Module query utilities
//! - [`linker_utils`] — Cross-module type checking utilities

#![no_std]
// Allow indexing loops in the interpreter — the patterns are intentional
// and converting to iterators would reduce clarity in the bytecode dispatch.
#![allow(clippy::needless_range_loop)]
#![allow(clippy::suspicious_else_formatting)]
#![allow(clippy::collapsible_else_if)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::field_reassign_with_default)]
#![allow(clippy::vec_init_then_push)]
#![allow(clippy::if_same_then_else)]
#![allow(clippy::nonminimal_bool)]
#![allow(clippy::manual_memcpy)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::large_enum_variant)]
#![allow(clippy::possible_missing_else)]
#![allow(clippy::overly_complex_bool_expr)]
#![allow(clippy::derivable_impls)]
extern crate alloc;

// ── Public API layer ────────────────────────────────────────────────────
pub mod config;
pub mod engine;
pub mod instance;
pub mod module;

// ── Internal engine modules (stable for backward compat) ────────────────
pub mod decoder;
pub mod instance_utils;
pub mod linker;
pub mod linker_utils;
pub mod runtime;
pub mod store;
pub mod types;
pub mod validator;

/// Convenience re-exports for the most commonly used types.
pub mod prelude {
    pub use crate::config::Config;
    pub use crate::engine::Engine;
    pub use crate::instance::Instance;
    pub use crate::linker::Linker;
    pub use crate::module::Module;
    pub use crate::runtime::ExecResult;
    pub use crate::types::{FuncIdx, GlobalIdx, MemIdx, TableIdx, TypeIdx};
    pub use crate::types::{RuntimeClass, ValType, Value, WasmError};
}

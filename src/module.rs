//! High-level module representation.
//!
//! A [`Module`] wraps a decoded and validated WASM binary, ready for
//! instantiation.

use crate::decoder::{self, ExportKind, WasmModule};
use crate::engine::Engine;
use crate::instance_utils::{exported_global_index, exported_memory_index, exported_table_index};
use crate::types::WasmError;
use crate::validator;

/// A decoded and validated WebAssembly module.
///
/// Created via [`Module::new`], which performs both decoding and validation
/// in a single step.
pub struct Module {
    inner: WasmModule,
}

impl Module {
    /// Decode and validate a WASM binary.
    pub fn new(_engine: &Engine, bytes: &[u8]) -> Result<Self, WasmError> {
        let module = decoder::decode(bytes)?;
        validator::validate(&module)?;
        Ok(Self { inner: module })
    }

    /// Look up an exported function by name, returning its function index.
    pub fn export_func(&self, name: &str) -> Option<u32> {
        self.inner.find_export_func(name.as_bytes())
    }

    /// Look up an exported global by name, returning its global index.
    pub fn export_global(&self, name: &str) -> Option<u32> {
        exported_global_index(&self.inner, name)
    }

    /// Look up an exported memory by name, returning its memory index.
    pub fn export_memory(&self, name: &str) -> Option<u32> {
        exported_memory_index(&self.inner, name)
    }

    /// Look up an exported table by name, returning its table index.
    pub fn export_table(&self, name: &str) -> Option<u32> {
        exported_table_index(&self.inner, name)
    }

    /// List all exported function names and their indices.
    pub fn exported_funcs(&self) -> alloc::vec::Vec<(&[u8], u32)> {
        let mut result = alloc::vec::Vec::new();
        for export in &self.inner.exports {
            if let ExportKind::Func(idx) = export.kind {
                let name = self.inner.get_name(export.name_offset, export.name_len);
                result.push((name, idx));
            }
        }
        result
    }

    /// Consume the `Module` and return the underlying `WasmModule`.
    pub fn into_inner(self) -> WasmModule {
        self.inner
    }

    /// Borrow the underlying `WasmModule`.
    pub fn as_inner(&self) -> &WasmModule {
        &self.inner
    }

    /// Mutably borrow the underlying `WasmModule`.
    pub fn as_inner_mut(&mut self) -> &mut WasmModule {
        &mut self.inner
    }
}

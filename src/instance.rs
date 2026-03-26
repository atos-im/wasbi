//! High-level instance representation.
//!
//! An [`Instance`] wraps a running WASM instance, providing a clean API
//! for calling functions, accessing memory/globals, and managing fuel.

use alloc::vec::Vec;

use crate::engine::Engine;
use crate::module::Module;
use crate::runtime::{ExecResult, WasmInstance};
use crate::types::{Value, WasmError};

/// A running WebAssembly instance.
///
/// Created from a [`Module`] and an [`Engine`]. Provides typed accessors
/// for memory, globals, tables, and fuel management.
pub struct Instance {
    inner: WasmInstance,
}

impl Instance {
    /// Instantiate a module with the engine's configuration.
    pub fn new(module: Module, engine: &Engine) -> Result<Self, WasmError> {
        let config = engine.config();
        let inner =
            WasmInstance::with_class(module.into_inner(), config.fuel, config.runtime_class)?;
        Ok(Self { inner })
    }

    // ── Execution ───────────────────────────────────────────────────────

    /// Call an exported function by name.
    pub fn call(&mut self, name: &str, args: &[Value]) -> ExecResult {
        let func_idx = match self.inner.module.find_export_func(name.as_bytes()) {
            Some(idx) => idx,
            None => return ExecResult::Trap(WasmError::FunctionNotFound(0)),
        };
        self.inner.call_func(func_idx, args)
    }

    /// Call a function by its raw index.
    pub fn call_by_index(&mut self, func_idx: u32, args: &[Value]) -> ExecResult {
        self.inner.call_func(func_idx, args)
    }

    /// Run the module's start function, if one exists.
    pub fn run_start(&mut self) -> ExecResult {
        self.inner.run_start()
    }

    /// Continue execution until completion, fuel exhaustion, or host call.
    pub fn run(&mut self) -> ExecResult {
        self.inner.run()
    }

    /// Resume execution after a host call returned a value.
    pub fn resume(&mut self, return_value: Option<Value>) -> ExecResult {
        self.inner.resume(return_value)
    }

    /// Resume execution after a host call raised an exception.
    pub fn resume_with_exception(&mut self, tag_idx: u32, values: Vec<Value>) -> ExecResult {
        self.inner.resume_with_exception(tag_idx, values)
    }

    // ── Fuel ────────────────────────────────────────────────────────────

    /// Get the remaining fuel budget.
    pub fn fuel(&self) -> u64 {
        self.inner.fuel_state.fuel
    }

    /// Set the fuel budget.
    pub fn set_fuel(&mut self, fuel: u64) {
        self.inner.fuel_state.fuel = fuel;
    }

    /// Check whether execution has finished.
    pub fn is_finished(&self) -> bool {
        self.inner.fuel_state.finished
    }

    // ── Memory ──────────────────────────────────────────────────────────

    /// Get a shared reference to a linear memory by index.
    pub fn memory(&self, idx: usize) -> Option<&[u8]> {
        let mem = self.inner.memory_store.memories.get(idx)?;
        let size = self
            .inner
            .memory_store
            .memory_sizes
            .get(idx)
            .copied()
            .unwrap_or(mem.len());
        Some(&mem[..size])
    }

    /// Get a mutable reference to a linear memory by index.
    pub fn memory_mut(&mut self, idx: usize) -> Option<&mut [u8]> {
        let size = self.inner.memory_store.memory_sizes.get(idx).copied()?;
        let mem = self.inner.memory_store.memories.get_mut(idx)?;
        Some(&mut mem[..size])
    }

    /// Get the size of a linear memory in bytes.
    pub fn memory_size(&self, idx: usize) -> Option<usize> {
        self.inner.memory_store.memory_sizes.get(idx).copied()
    }

    // ── Globals ─────────────────────────────────────────────────────────

    /// Read a global value by index.
    pub fn global(&self, idx: usize) -> Option<Value> {
        self.inner.global_store.globals.get(idx).copied()
    }

    /// Write a global value by index.
    pub fn set_global(&mut self, idx: usize, val: Value) {
        if let Some(g) = self.inner.global_store.globals.get_mut(idx) {
            *g = val;
        }
    }

    // ── Tables ──────────────────────────────────────────────────────────

    /// Get a shared reference to a table by index.
    pub fn table(&self, idx: usize) -> Option<&[Option<u32>]> {
        self.inner.table_store.tables.get(idx).map(|t| t.as_slice())
    }

    // ── Internal access ─────────────────────────────────────────────────

    /// Consume the `Instance` and return the underlying `WasmInstance`.
    pub fn into_inner(self) -> WasmInstance {
        self.inner
    }

    /// Borrow the underlying `WasmInstance`.
    pub fn as_inner(&self) -> &WasmInstance {
        &self.inner
    }

    /// Mutably borrow the underlying `WasmInstance`.
    pub fn as_inner_mut(&mut self) -> &mut WasmInstance {
        &mut self.inner
    }
}

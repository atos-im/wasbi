//! Host function registration and import linking.
//!
//! The [`Linker`] allows embedders to register host functions by
//! (module, field) name. When an [`Instance`](crate::instance::Instance) encounters a
//! [`HostCall`](crate::runtime::ExecResult::HostCall), the linker resolves and
//! dispatches the call automatically.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::decoder::ImportKind;
use crate::runtime::{ExecResult, WasmInstance};
use crate::types::{Value, WasmError};

/// Narrow host-side view into the running instance during an import call.
pub struct Caller<'a> {
    instance: &'a mut WasmInstance,
}

impl<'a> Caller<'a> {
    fn new(instance: &'a mut WasmInstance) -> Self {
        Self { instance }
    }

    /// Read the remaining fuel budget.
    pub fn fuel(&self) -> u64 {
        self.instance.get_fuel()
    }

    /// Replace the remaining fuel budget.
    pub fn set_fuel(&mut self, fuel: u64) {
        self.instance.set_fuel(fuel);
    }

    /// Whether execution has finished.
    pub fn is_finished(&self) -> bool {
        self.instance.is_finished()
    }

    /// Mark the instance as finished.
    pub fn set_finished(&mut self, finished: bool) {
        self.instance.set_finished(finished);
    }

    /// Read a linear memory as a slice.
    pub fn memory(&self, idx: usize) -> Option<&[u8]> {
        self.instance
            .get_memory(idx)
            .map(|memory| memory.as_slice())
    }

    /// Mutably borrow a linear memory as a slice.
    pub fn memory_mut(&mut self, idx: usize) -> Option<&mut [u8]> {
        self.instance
            .get_memory_mut(idx)
            .map(|memory| memory.as_mut_slice())
    }

    /// Read the current byte length of a linear memory.
    pub fn memory_size(&self, idx: usize) -> Option<usize> {
        self.instance.get_memory_size(idx)
    }

    /// Read a global value.
    pub fn global(&self, idx: usize) -> Option<Value> {
        self.instance.get_global(idx)
    }

    /// Update a global value.
    pub fn set_global(&mut self, idx: usize, value: Value) {
        self.instance.set_global(idx, value);
    }

    /// Read a table as a slice.
    pub fn table(&self, idx: usize) -> Option<&[Option<u32>]> {
        self.instance.get_table(idx).map(|table| table.as_slice())
    }
}

/// A host function that can be called from WASM.
///
/// Receives a narrow [`Caller`] for memory/global/fuel access and the arguments
/// popped from the WASM stack. Returns an optional value to push back, or an
/// error to trap.
pub type HostFn = Box<dyn for<'a> Fn(Caller<'a>, &[Value]) -> Result<Option<Value>, WasmError>>;

/// Registers host functions and resolves WASM imports.
///
/// # Example
///
/// ```
/// use wasbi::prelude::*;
/// use wasbi::linker::Linker;
///
/// let mut linker = Linker::new();
/// linker.func_wrap("env", "add", |_caller, args| {
///     let a = args[0].as_i32();
///     let b = args[1].as_i32();
///     Ok(Some(Value::I32(a + b)))
/// });
/// ```
pub struct Linker {
    bindings: Vec<Binding>,
}

struct Binding {
    module_name: String,
    field_name: String,
    func: HostFn,
}

impl Linker {
    /// Create an empty linker.
    pub fn new() -> Self {
        Self {
            bindings: Vec::new(),
        }
    }

    /// Register a host function under the given module and field name.
    ///
    /// Returns `&mut Self` for fluent chaining.
    pub fn func_wrap(
        &mut self,
        module_name: &str,
        field_name: &str,
        func: impl for<'a> Fn(Caller<'a>, &[Value]) -> Result<Option<Value>, WasmError> + 'static,
    ) -> &mut Self {
        self.bindings.push(Binding {
            module_name: String::from(module_name),
            field_name: String::from(field_name),
            func: Box::new(func),
        });
        self
    }

    /// Resolve a host call by looking up the import's (module, field) name
    /// in the registered bindings.
    ///
    /// `func_idx` is the WASM function index of the imported function.
    pub fn dispatch(
        &self,
        instance: &mut crate::instance::Instance,
        func_idx: u32,
        args: &[Value],
    ) -> Result<Option<Value>, WasmError> {
        self.dispatch_raw(instance.as_inner_mut(), func_idx, args)
    }

    fn dispatch_raw(
        &self,
        instance: &mut WasmInstance,
        func_idx: u32,
        args: &[Value],
    ) -> Result<Option<Value>, WasmError> {
        // Find the import entry for this function index.
        let mut seen = 0u32;
        let mut found = None;
        for imp in &instance.module.imports {
            if let ImportKind::Func(_) = imp.kind {
                if seen == func_idx {
                    found = Some(imp);
                    break;
                }
                seen = seen.saturating_add(1);
            }
        }

        let imp = match found {
            Some(imp) => imp,
            None => return Err(WasmError::ImportNotFound(func_idx)),
        };

        let mod_name = instance
            .module
            .get_name(imp.module_name_offset, imp.module_name_len);
        let field_name = instance
            .module
            .get_name(imp.field_name_offset, imp.field_name_len);

        for binding in &self.bindings {
            if binding.module_name.as_bytes() == mod_name
                && binding.field_name.as_bytes() == field_name
            {
                return (binding.func)(Caller::new(instance), args);
            }
        }

        Err(WasmError::ImportNotFound(func_idx))
    }
}

impl Default for Linker {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::instance::Instance {
    /// Run to completion, automatically dispatching host calls via the linker.
    ///
    /// This is a convenience method that wraps the run/resume loop.
    /// For each `HostCall`, the linker resolves the import and calls the
    /// registered host function.
    pub fn run_with_linker(&mut self, linker: &Linker) -> ExecResult {
        loop {
            let result = self.run();
            match result {
                ExecResult::HostCall(func_idx, ref args, arg_count) => {
                    let args = &args[..arg_count as usize];
                    match linker.dispatch_raw(self.as_inner_mut(), func_idx, args) {
                        Ok(ret) => {
                            let resumed = self.resume(ret);
                            match resumed {
                                ExecResult::Ok => {
                                    if self.is_finished() {
                                        return ExecResult::Ok;
                                    }
                                    // continue loop
                                }
                                other => return other,
                            }
                        }
                        Err(e) => return ExecResult::Trap(e),
                    }
                }
                other => return other,
            }
        }
    }
}

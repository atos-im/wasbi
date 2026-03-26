#![no_main]
use libfuzzer_sys::fuzz_target;
use wasbi::prelude::*;

fuzz_target!(|data: &[u8]| {
    // Full pipeline: decode + validate + instantiate + run start should never panic
    let engine = Engine::default();
    if let Ok(module) = Module::new(&engine, data) {
        if let Ok(mut instance) = Instance::new(module, &engine) {
            let _ = instance.run_start();
            // Try calling the first exported function if any
            // (fuel will prevent infinite loops)
        }
    }
});

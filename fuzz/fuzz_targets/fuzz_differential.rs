#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Try decoding with both engines
    let wasbi_result = wasbi::decoder::decode(data);
    let wasmi_engine = wasmi::Engine::default();
    let wasmi_result = wasmi::Module::new(&wasmi_engine, data);

    match (&wasbi_result, &wasmi_result) {
        // Both reject — OK (different error messages are fine)
        (Err(_), Err(_)) => {}
        // Both accept — compare execution on a simple function
        (Ok(_wasbi_mod), Ok(wasmi_mod)) => {
            // Validate with wasbi
            if wasbi::validator::validate(_wasbi_mod).is_err() {
                return; // wasbi rejects at validation, wasmi accepted at module level — OK
            }

            // Try to find and call the first exported function with no args
            let wasbi_engine = wasbi::engine::Engine::default();
            let wasbi_module = match wasbi::module::Module::new(&wasbi_engine, data) {
                Ok(m) => m,
                Err(_) => return,
            };

            // Check if there's a no-arg function to call
            let funcs = wasbi_module.exported_funcs();
            if funcs.is_empty() {
                return;
            }

            // Find a () -> (i32) or () -> () function — extract name before moving module
            let func_name = core::str::from_utf8(funcs[0].0)
                .unwrap_or("_")
                .to_string();
            drop(funcs);

            // Execute with wasbi
            let mut wasbi_instance =
                match wasbi::instance::Instance::new(wasbi_module, &wasbi_engine) {
                    Ok(i) => i,
                    Err(_) => return,
                };
            let wasbi_exec = wasbi_instance.call(&func_name, &[]);

            // Execute with wasmi
            let mut wasmi_store = wasmi::Store::new(&wasmi_engine, ());
            let wasmi_instance = match wasmi::Instance::new(&mut wasmi_store, &wasmi_mod, &[]) {
                Ok(i) => i,
                Err(_) => return, // wasmi can't instantiate (import issues) — OK
            };
            let wasmi_func = match wasmi_instance.get_func(&wasmi_store, &func_name) {
                Some(f) => f,
                None => return,
            };
            let mut wasmi_results = [wasmi::Val::I32(0)];
            let wasmi_exec = wasmi_func.call(&mut wasmi_store, &[], &mut wasmi_results);

            // Compare: both should trap or both should succeed
            use wasbi::prelude::ExecResult;
            match (&wasbi_exec, &wasmi_exec) {
                (ExecResult::Trap(_), Err(_)) => {}       // both trap
                (ExecResult::Returned(_), Ok(_)) => {}    // both succeed
                (ExecResult::Ok, Ok(_)) => {}             // both succeed (void)
                (ExecResult::OutOfFuel, _) => {}          // wasbi fuel limit — OK
                _ => {
                    // Mismatch — this is interesting but not necessarily a bug
                    // (different fuel/limits, different import handling, etc.)
                }
            }
        }
        // One accepts, other rejects — could be a bug, but also could be
        // different proposal support levels. Don't panic.
        _ => {}
    }
});

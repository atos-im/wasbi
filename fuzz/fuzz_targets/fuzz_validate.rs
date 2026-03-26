#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Decode + validate should never panic
    if let Ok(module) = wasbi::decoder::decode(data) {
        let _ = wasbi::validator::validate(&module);
    }
});

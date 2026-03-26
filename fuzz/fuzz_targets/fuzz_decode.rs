#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Decode should never panic on arbitrary input
    let _ = wasbi::decoder::decode(data);
});

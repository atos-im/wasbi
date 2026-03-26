//! Simple wall-clock benchmarks for wasbi engine operations.
//!
//! Run with: cargo test --release -p wasbi --test basic_bench
//! (These are integration tests that print timing, not cargo bench.)

use std::time::Instant;
use wasbi::prelude::*;

const HEADER: &[u8] = &[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
const ITERATIONS: u32 = 10_000;

fn module_const_42() -> Vec<u8> {
    let mut buf = Vec::from(HEADER);
    buf.extend_from_slice(&[0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7F]);
    buf.extend_from_slice(&[0x03, 0x02, 0x01, 0x00]);
    buf.extend_from_slice(&[0x07, 0x05, 0x01, 0x01, b'f', 0x00, 0x00]);
    buf.extend_from_slice(&[0x0A, 0x06, 0x01, 0x04, 0x00, 0x41, 0x2A, 0x0B]);
    buf
}

fn module_countdown() -> Vec<u8> {
    let mut buf = Vec::from(HEADER);
    buf.extend_from_slice(&[0x01, 0x06, 0x01, 0x60, 0x01, 0x7F, 0x01, 0x7F]);
    buf.extend_from_slice(&[0x03, 0x02, 0x01, 0x00]);
    buf.extend_from_slice(&[0x07, 0x05, 0x01, 0x01, b'f', 0x00, 0x00]);
    let body: &[u8] = &[
        0x03, 0x40, // loop (void)
        0x20, 0x00, // local.get 0
        0x41, 0x01, // i32.const 1
        0x6B, // i32.sub
        0x22, 0x00, // local.tee 0
        0x0D, 0x00, // br_if 0
        0x0B, // end loop
        0x20, 0x00, // local.get 0
    ];
    let body_len = body.len() + 2;
    buf.push(0x0A);
    buf.push((body_len + 2) as u8);
    buf.push(0x01);
    buf.push(body_len as u8);
    buf.push(0x00);
    buf.extend_from_slice(body);
    buf.push(0x0B);
    buf
}

fn bench(name: &str, mut f: impl FnMut()) {
    // Warmup
    for _ in 0..100 {
        f();
    }
    let start = Instant::now();
    for _ in 0..ITERATIONS {
        f();
    }
    let elapsed = start.elapsed();
    let per_iter = elapsed / ITERATIONS;
    println!("  {name}: {per_iter:?}/iter ({ITERATIONS} iterations, {elapsed:?} total)");
}

fn main() {
    println!("wasbi benchmarks (release mode recommended):");

    let wasm = module_const_42();
    let engine = Engine::default();

    bench("decode", || {
        let _ = wasbi::decoder::decode(&wasm).unwrap();
    });

    bench("decode+validate (Module::new)", || {
        let _ = Module::new(&engine, &wasm).unwrap();
    });

    bench("instantiate", || {
        let module = Module::new(&engine, &wasm).unwrap();
        let _ = Instance::new(module, &engine).unwrap();
    });

    let module = Module::new(&engine, &wasm).unwrap();
    let mut instance = Instance::new(module, &engine).unwrap();
    bench("call const_42", || {
        instance.set_fuel(1000);
        let _ = instance.call("f", &[]);
    });

    let wasm2 = module_countdown();
    let module2 = Module::new(&engine, &wasm2).unwrap();
    let mut instance2 = Instance::new(module2, &engine).unwrap();
    bench("countdown 1000 iterations", || {
        instance2.set_fuel(100_000);
        let _ = instance2.call("f", &[Value::I32(1000)]);
    });
}

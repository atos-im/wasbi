use crate::wasm::decoder::WasmModule;
use crate::wasm::runtime::ExecResult;
use crate::wasm::store::Store;
use crate::wasm::types::{Value, V128, WasmError};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use wasbi::config::Config;
use wasbi::engine::Engine;
use wasbi::linker::ExternVal;
use wasbi::types::RuntimeClass;
use wast::{
    QuoteWat, WastDirective, WastExecute, WastRet, Wat,
    core::{NanPattern, V128Pattern, WastArgCore, WastRetCore},
    lexer::Lexer,
    parser::ParseBuffer,
    token::{F32, F64, Id},
};

const DEFAULT_FUEL: u64 = 1_000_000_000;
const SPECTEST_MODULE: &str = "spectest";

// ═══════════════════════════════════════════════════════════════════════════
// Legacy EH preprocessor (~600 lines) — pure text transformation, kept as-is
// ═══════════════════════════════════════════════════════════════════════════

/// Preprocess legacy exception handling syntax that the `wast` crate can't parse.
/// Transforms folded `(try (do ...) (catch ...) ...)` into flat form:
///   `try ... catch $tag ... catch_all ... end`
/// Also handles `(delegate ...)` which ends a try without `end`.
fn preprocess_legacy_eh(input: &str) -> String {
    // Quick check: if no `(do ` pattern exists, nothing to transform.
    if !input.contains("(do ") && !input.contains("(do)") {
        return input.to_string();
    }

    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 256);
    let mut i = 0;

    // Track try-block nesting to know when to emit `end`
    // Each entry: true = needs `end`, false = ended by `delegate`
    let mut try_stack: Vec<bool> = Vec::new();

    while i < len {
        // Skip ;; line comments
        if i + 1 < len && bytes[i] == b';' && bytes[i + 1] == b';' {
            while i < len && bytes[i] != b'\n' {
                out.push(bytes[i] as char);
                i += 1;
            }
            continue;
        }
        // Skip (; block comments ;)
        if i + 1 < len && bytes[i] == b'(' && bytes[i + 1] == b';' {
            out.push('(');
            out.push(';');
            i += 2;
            let mut depth = 1;
            while i < len && depth > 0 {
                if i + 1 < len && bytes[i] == b'(' && bytes[i + 1] == b';' {
                    depth += 1;
                    out.push('(');
                    out.push(';');
                    i += 2;
                } else if i + 1 < len && bytes[i] == b';' && bytes[i + 1] == b')' {
                    depth -= 1;
                    out.push(';');
                    out.push(')');
                    i += 2;
                } else {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
            continue;
        }

        // Match `(try` at a word boundary
        if bytes[i] == b'(' && matches_keyword(bytes, i + 1, b"try") {
            let after = i + 1 + 3;
            if after >= len || !is_ident_char(bytes[after]) {
                out.push_str("try");
                i = after;
                try_stack.push(true);
                continue;
            }
        }

        // Match `(do` at word boundary — remove `(do` and later its closing `)`
        if bytes[i] == b'(' && matches_keyword(bytes, i + 1, b"do") {
            let after = i + 1 + 2;
            if after >= len || !is_ident_char(bytes[after]) {
                i = after;
                let mut j = i;
                while j < len && (bytes[j] == b' ' || bytes[j] == b'\t' || bytes[j] == b'\n' || bytes[j] == b'\r') {
                    j += 1;
                }
                if j < len && bytes[j] == b')' {
                    i = j + 1;
                } else {
                    let body_end = find_matching_close(bytes, i);
                    while i < body_end {
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                    if i < len && bytes[i] == b')' {
                        i += 1;
                    }
                }
                out.push('\n');
                continue;
            }
        }

        // Match `(catch` at word boundary (but not `(catch_all`)
        if bytes[i] == b'(' && matches_keyword(bytes, i + 1, b"catch") {
            let after = i + 1 + 5;
            if after < len && bytes[after] == b'_' {
                // This is `(catch_all` — handle below
            } else if after >= len || !is_ident_char(bytes[after]) {
                out.push_str("catch");
                i = after;
                while i < len && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    out.push(bytes[i] as char);
                    i += 1;
                }
                while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b')' {
                    out.push(bytes[i] as char);
                    i += 1;
                }
                let close = find_matching_close_from(bytes, i, 0);
                while i < close {
                    out.push(bytes[i] as char);
                    i += 1;
                }
                if i < len && bytes[i] == b')' {
                    i += 1;
                }
                out.push('\n');
                continue;
            }
        }

        // Match `(catch_all`
        if bytes[i] == b'(' && matches_keyword(bytes, i + 1, b"catch_all") {
            let after = i + 1 + 9;
            if after >= len || !is_ident_char(bytes[after]) {
                out.push_str("catch_all");
                i = after;
                let close = find_matching_close_from(bytes, i, 0);
                while i < close {
                    out.push(bytes[i] as char);
                    i += 1;
                }
                if i < len && bytes[i] == b')' {
                    i += 1;
                }
                out.push('\n');
                continue;
            }
        }

        // Match `(delegate`
        if bytes[i] == b'(' && matches_keyword(bytes, i + 1, b"delegate") {
            let after = i + 1 + 8;
            if after >= len || !is_ident_char(bytes[after]) {
                out.push_str("delegate");
                i = after;
                while i < len && bytes[i] != b')' {
                    out.push(bytes[i] as char);
                    i += 1;
                }
                if i < len && bytes[i] == b')' {
                    i += 1;
                }
                if let Some(last) = try_stack.last_mut() {
                    *last = false;
                }
                out.push('\n');
                continue;
            }
        }

        // Match `)` that closes a `(try`
        if bytes[i] == b')' && !try_stack.is_empty() {
            out.push(')');
            i += 1;
            continue;
        }

        out.push(bytes[i] as char);
        i += 1;
    }

    drop(out);
    drop(try_stack);
    preprocess_legacy_eh_proper(input)
}

fn find_matching_close(bytes: &[u8], start: usize) -> usize {
    let mut depth = 1;
    let mut i = start;
    let len = bytes.len();
    while i < len {
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        } else if bytes[i] == b';' && i + 1 < len && bytes[i + 1] == b';' {
            while i < len && bytes[i] != b'\n' { i += 1; }
            continue;
        } else if bytes[i] == b'"' {
            i += 1;
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\\' { i += 1; }
                i += 1;
            }
        }
        i += 1;
    }
    start
}

fn find_matching_close_from(bytes: &[u8], start: usize, extra_depth: usize) -> usize {
    let mut depth: i32 = extra_depth as i32;
    let mut i = start;
    let len = bytes.len();
    while i < len {
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' {
            if depth == 0 {
                return i;
            }
            depth -= 1;
        } else if bytes[i] == b';' && i + 1 < len && bytes[i + 1] == b';' {
            while i < len && bytes[i] != b'\n' { i += 1; }
            continue;
        } else if bytes[i] == b'"' {
            i += 1;
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\\' { i += 1; }
                i += 1;
            }
        }
        i += 1;
    }
    start
}

fn matches_keyword(bytes: &[u8], start: usize, keyword: &[u8]) -> bool {
    let end = start + keyword.len();
    if end > bytes.len() { return false; }
    &bytes[start..end] == keyword
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' || b == b'$'
}

/// Proper recursive preprocessor for legacy EH syntax.
fn preprocess_legacy_eh_proper(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 256);
    let mut pos = 0;
    process_sexp_stream(bytes, &mut pos, &mut out, false);
    out
}

fn process_sexp_stream(bytes: &[u8], pos: &mut usize, out: &mut String, inside_paren: bool) {
    let len = bytes.len();
    while *pos < len {
        if bytes[*pos].is_ascii_whitespace() {
            out.push(bytes[*pos] as char);
            *pos += 1;
            continue;
        }

        if *pos + 1 < len && bytes[*pos] == b';' && bytes[*pos + 1] == b';' {
            while *pos < len && bytes[*pos] != b'\n' {
                out.push(bytes[*pos] as char);
                *pos += 1;
            }
            continue;
        }

        if *pos + 1 < len && bytes[*pos] == b'(' && bytes[*pos + 1] == b';' {
            let start = *pos;
            *pos += 2;
            let mut depth = 1;
            while *pos < len && depth > 0 {
                if *pos + 1 < len && bytes[*pos] == b'(' && bytes[*pos + 1] == b';' {
                    depth += 1; *pos += 2;
                } else if *pos + 1 < len && bytes[*pos] == b';' && bytes[*pos + 1] == b')' {
                    depth -= 1; *pos += 2;
                } else {
                    *pos += 1;
                }
            }
            out.push_str(&String::from_utf8_lossy(&bytes[start..*pos]));
            continue;
        }

        if bytes[*pos] == b')' {
            if inside_paren {
                return;
            }
            out.push(')');
            *pos += 1;
            continue;
        }

        if bytes[*pos] == b'(' {
            *pos += 1;
            skip_whitespace(bytes, pos);

            if peek_keyword(bytes, *pos, b"try") {
                process_try_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"do") {
                process_do_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"catch_all") {
                process_catch_all_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"catch") && !peek_keyword(bytes, *pos, b"catch_all") {
                process_catch_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"delegate") {
                process_delegate(bytes, pos, out);
            } else {
                out.push('(');
                process_sexp_stream(bytes, pos, out, true);
                if *pos < bytes.len() && bytes[*pos] == b')' {
                    out.push(')');
                    *pos += 1;
                }
            }
            continue;
        }

        if bytes[*pos] == b'"' {
            out.push('"');
            *pos += 1;
            while *pos < len && bytes[*pos] != b'"' {
                if bytes[*pos] == b'\\' {
                    out.push(bytes[*pos] as char);
                    *pos += 1;
                    if *pos < len {
                        out.push(bytes[*pos] as char);
                        *pos += 1;
                    }
                } else {
                    out.push(bytes[*pos] as char);
                    *pos += 1;
                }
            }
            if *pos < len {
                out.push('"');
                *pos += 1;
            }
            continue;
        }

        while *pos < len && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'(' && bytes[*pos] != b')' && bytes[*pos] != b'"' {
            if bytes[*pos] == b';' && *pos + 1 < len && bytes[*pos + 1] == b';' {
                break;
            }
            out.push(bytes[*pos] as char);
            *pos += 1;
        }
    }
}

fn skip_whitespace(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
}

fn peek_keyword(bytes: &[u8], pos: usize, kw: &[u8]) -> bool {
    let end = pos + kw.len();
    if end > bytes.len() { return false; }
    if &bytes[pos..end] != kw { return false; }
    end >= bytes.len() || !is_ident_char(bytes[end])
}

fn process_try_block(bytes: &[u8], pos: &mut usize, out: &mut String) {
    out.push_str("try");
    *pos += 3;

    let mut has_delegate = false;

    while *pos < bytes.len() {
        skip_whitespace_emit(bytes, pos, out);

        if *pos >= bytes.len() { break; }

        if bytes[*pos] == b')' {
            *pos += 1;
            break;
        }

        if bytes[*pos] == b'(' {
            *pos += 1;
            skip_whitespace(bytes, pos);

            if peek_keyword(bytes, *pos, b"do") {
                process_do_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"catch_all") {
                process_catch_all_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"catch") && !peek_keyword(bytes, *pos, b"catch_all") {
                process_catch_block(bytes, pos, out);
            } else if peek_keyword(bytes, *pos, b"delegate") {
                process_delegate(bytes, pos, out);
                has_delegate = true;
            } else if peek_keyword(bytes, *pos, b"result") {
                out.push('(');
                process_sexp_stream(bytes, pos, out, true);
                if *pos < bytes.len() && bytes[*pos] == b')' {
                    out.push(')');
                    *pos += 1;
                }
            } else {
                out.push('(');
                process_sexp_stream(bytes, pos, out, true);
                if *pos < bytes.len() && bytes[*pos] == b')' {
                    out.push(')');
                    *pos += 1;
                }
            }
            continue;
        }

        if bytes[*pos] == b'$' {
            while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'(' && bytes[*pos] != b')' {
                out.push(bytes[*pos] as char);
                *pos += 1;
            }
            continue;
        }

        while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'(' && bytes[*pos] != b')' {
            out.push(bytes[*pos] as char);
            *pos += 1;
        }
    }

    if !has_delegate {
        out.push_str(" end");
    }
}

fn process_do_block(bytes: &[u8], pos: &mut usize, out: &mut String) {
    *pos += 2;
    process_sexp_stream(bytes, pos, out, true);
    if *pos < bytes.len() && bytes[*pos] == b')' {
        *pos += 1;
    }
    out.push('\n');
}

fn process_catch_block(bytes: &[u8], pos: &mut usize, out: &mut String) {
    out.push_str(" catch");
    *pos += 5;
    skip_whitespace_emit(bytes, pos, out);
    while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b')' && bytes[*pos] != b'(' {
        out.push(bytes[*pos] as char);
        *pos += 1;
    }
    process_sexp_stream(bytes, pos, out, true);
    if *pos < bytes.len() && bytes[*pos] == b')' {
        *pos += 1;
    }
    out.push('\n');
}

fn process_catch_all_block(bytes: &[u8], pos: &mut usize, out: &mut String) {
    out.push_str(" catch_all");
    *pos += 9;
    process_sexp_stream(bytes, pos, out, true);
    if *pos < bytes.len() && bytes[*pos] == b')' {
        *pos += 1;
    }
    out.push('\n');
}

fn process_delegate(bytes: &[u8], pos: &mut usize, out: &mut String) {
    out.push_str(" delegate");
    *pos += 8;
    while *pos < bytes.len() && bytes[*pos] != b')' {
        out.push(bytes[*pos] as char);
        *pos += 1;
    }
    if *pos < bytes.len() && bytes[*pos] == b')' {
        *pos += 1;
    }
    out.push('\n');
}

fn skip_whitespace_emit(bytes: &[u8], pos: &mut usize, out: &mut String) {
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        out.push(bytes[*pos] as char);
        *pos += 1;
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Runner types
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Pass,
    Fail,
    Skip,
}

#[derive(Debug, Clone)]
pub struct FailureDetail {
    pub line: usize,
    pub kind: &'static str,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct FileReport {
    pub path: PathBuf,
    pub total_assertions: usize,
    pub passed_assertions: usize,
    pub skipped_assertions: usize,
    pub failures: Vec<FailureDetail>,
    pub skipped_reasons: Vec<String>,
}

impl FileReport {
    pub fn status(&self) -> FileStatus {
        if !self.failures.is_empty() {
            FileStatus::Fail
        } else if self.passed_assertions == 0 && self.skipped_assertions > 0 {
            FileStatus::Skip
        } else {
            FileStatus::Pass
        }
    }
}

#[derive(Debug)]
struct DirectiveError {
    kind: &'static str,
    message: String,
    counts_as_assertion: bool,
}

impl DirectiveError {
    fn directive(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            counts_as_assertion: false,
        }
    }

    fn assertion(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            counts_as_assertion: true,
        }
    }
}

#[derive(Debug)]
enum DirectiveOutcome {
    NonAssertion,
    AssertionPassed,
    AssertionSkipped(String),
}

#[derive(Debug, Clone)]
struct RunnerError {
    kind: &'static str,
    message: String,
    exception: Option<(u32, Vec<Value>)>,
}

impl RunnerError {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            exception: None,
        }
    }

    fn exception(tag_idx: u32, values: Vec<Value>) -> Self {
        Self {
            kind: "trap",
            message: "unhandled exception".to_string(),
            exception: Some((tag_idx, values)),
        }
    }

    fn trap(err: WasmError) -> Self {
        Self::new("trap", trap_message(&err))
    }
}

type RunnerResult<T> = std::result::Result<T, RunnerError>;

// ═══════════════════════════════════════════════════════════════════════════
// WastRunner — uses Store + Linker APIs
// ═══════════════════════════════════════════════════════════════════════════

pub struct WastRunner {
    verbose: bool,
    store: Store,
    module_definitions: HashMap<String, Vec<u8>>,
    current_instance: Option<usize>,
    anonymous_instances: usize,
    gc_enabled: bool,
    multi_memory_enabled: bool,
    reject_multi_table: bool,
    last_invoke_idx: Option<usize>,
}

impl WastRunner {
    pub fn new(verbose: bool) -> Self {
        let mut config = Config::default();
        config.fuel = DEFAULT_FUEL;
        config.runtime_class = RuntimeClass::BestEffort;
        let engine = Engine::new(config);
        let mut store = Store::new(engine);

        // Register spectest host functions in linker
        let v = verbose;
        store.linker().func_wrap("spectest", "print", move |_caller, _args| {
            if v { println!("[spectest] print()"); }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print_i32", move |_caller, args| {
            if v { println!("[spectest] print_i32({})", args.get(0).copied().unwrap_or(Value::I32(0)).as_i32()); }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print_i64", move |_caller, args| {
            if v { println!("[spectest] print_i64({})", args.get(0).copied().unwrap_or(Value::I64(0)).as_i64()); }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print_f32", move |_caller, args| {
            if v { println!("[spectest] print_f32({:?})", args.get(0).copied().unwrap_or(Value::F32(0.0))); }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print_f64", move |_caller, args| {
            if v { println!("[spectest] print_f64({:?})", args.get(0).copied().unwrap_or(Value::F64(0.0))); }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print_i32_f32", move |_caller, args| {
            if v {
                let i = args.get(0).copied().unwrap_or(Value::I32(0)).as_i32();
                let f = args.get(1).copied().unwrap_or(Value::F32(0.0)).as_f32();
                println!("[spectest] print_i32_f32({i}, {f:?})");
            }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print_f64_f64", move |_caller, args| {
            if v {
                let a = args.get(0).copied().unwrap_or(Value::F64(0.0)).as_f64();
                let b = args.get(1).copied().unwrap_or(Value::F64(0.0)).as_f64();
                println!("[spectest] print_f64_f64({a:?}, {b:?})");
            }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print32", move |_caller, args| {
            if v { println!("[spectest] print32({})", args.get(0).copied().unwrap_or(Value::I32(0)).as_i32()); }
            Ok(None)
        });
        let v = verbose;
        store.linker().func_wrap("spectest", "print64", move |_caller, args| {
            if v { println!("[spectest] print64({})", args.get(0).copied().unwrap_or(Value::I64(0)).as_i64()); }
            Ok(None)
        });

        // Register wasbi host functions
        store.linker().func_wrap("wasbi", "sys_yield", |_caller, _args| {
            Ok(Some(Value::I32(0)))
        });
        store.linker().func_wrap("wasbi", "sys_send", |caller, args| {
            let _mailbox_id = args[0].as_i32();
            let ptr = args[1].as_i32() as usize;
            let len = args[2].as_i32() as usize;
            let end = ptr.checked_add(len).ok_or(WasmError::MemoryOutOfBounds)?;
            let mem_size = caller.memory_size(0).unwrap_or(0);
            if end > mem_size {
                return Err(WasmError::MemoryOutOfBounds);
            }
            Ok(Some(Value::I32(0)))
        });
        store.linker().func_wrap("wasbi", "sys_recv", |caller, args| {
            let _mailbox_id = args[0].as_i32();
            let ptr = args[1].as_i32() as usize;
            let capacity = args[2].as_i32() as usize;
            let end = ptr.checked_add(capacity).ok_or(WasmError::MemoryOutOfBounds)?;
            let mem_size = caller.memory_size(0).unwrap_or(0);
            if end > mem_size {
                return Err(WasmError::MemoryOutOfBounds);
            }
            Ok(Some(Value::I32(0)))
        });
        store.linker().func_wrap("wasbi", "sys_exit", |mut caller, args| {
            caller.set_finished(true);
            Ok(Some(Value::I32(args[0].as_i32())))
        });
        store.linker().func_wrap("wasbi", "sys_energy_get", |caller, _args| {
            Ok(Some(Value::I64(caller.fuel() as i64)))
        });
        store.linker().func_wrap("wasbi", "log", |caller, args| {
            let ptr = args[0].as_i32() as usize;
            let len = args[1].as_i32() as usize;
            let end = ptr.checked_add(len).ok_or(WasmError::MemoryOutOfBounds)?;
            let mem_size = caller.memory_size(0).unwrap_or(0);
            if end > mem_size {
                return Err(WasmError::MemoryOutOfBounds);
            }
            Ok(None)
        });

        // Register spectest globals via ExternVal::Global pointing to a spectest instance.
        // We create a minimal spectest module with the required globals, memory, and table.
        let spectest_wasm = build_spectest_module();
        if let Ok(spectest_module) = crate::wasm::decoder::decode(&spectest_wasm) {
            if let Ok(idx) = store.instantiate(spectest_module, Some(SPECTEST_MODULE)) {
                let _ = idx;
                // The Store::instantiate with name already registers exports.
                // "shared_memory" points to the shared memory (index 1).
                store.linker().define(
                    SPECTEST_MODULE,
                    "shared_memory",
                    ExternVal::Memory(idx, 1),
                );
            }
        }

        Self {
            verbose,
            store,
            module_definitions: HashMap::new(),
            current_instance: None,
            anonymous_instances: 0,
            gc_enabled: false,
            multi_memory_enabled: false,
            reject_multi_table: false,
            last_invoke_idx: None,
        }
    }

    pub fn run_file(path: &Path, verbose: bool) -> Result<FileReport> {
        let raw_text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let text = if path.to_string_lossy().contains("legacy/") {
            preprocess_legacy_eh(&raw_text)
        } else {
            raw_text
        };
        let mut lexer = Lexer::new(&text);
        lexer.allow_confusing_unicode(true);
        let buffer = ParseBuffer::new_with_lexer(lexer)
            .map_err(|err| annotate_wast_error(err, path, &text))?;
        let wast = wast::parser::parse::<wast::Wast<'_>>(&buffer)
            .map_err(|err| annotate_wast_error(err, path, &text))?;

        let mut runner = Self::new(verbose);
        let path_str = path.to_string_lossy();
        if path_str.contains("proposals/gc/") || path_str.contains("proposals/wasm-3.0/") {
            runner.gc_enabled = true;
        }
        if path_str.contains("proposals/wasm-3.0/") {
            runner.multi_memory_enabled = true;
        }
        if path_str.contains("proposals/multi-memory/") || path_str.contains("proposals/custom-page-sizes/") {
            runner.multi_memory_enabled = true;
        }
        if path_str.contains("proposals/threads/") {
            runner.reject_multi_table = true;
        }
        let mut report = FileReport {
            path: path.to_path_buf(),
            total_assertions: 0,
            passed_assertions: 0,
            skipped_assertions: 0,
            failures: Vec::new(),
            skipped_reasons: Vec::new(),
        };

        for directive in wast.directives {
            let span = directive.span();
            let (line, _column) = span.linecol_in(&text);
            let line = line + 1;
            match runner.process_directive(directive) {
                Ok(DirectiveOutcome::NonAssertion) => {}
                Ok(DirectiveOutcome::AssertionPassed) => {
                    report.total_assertions += 1;
                    report.passed_assertions += 1;
                }
                Ok(DirectiveOutcome::AssertionSkipped(reason)) => {
                    report.total_assertions += 1;
                    report.skipped_assertions += 1;
                    report.skipped_reasons.push(format!("line {line}: {reason}"));
                }
                Err(error) => {
                    if error.counts_as_assertion {
                        report.total_assertions += 1;
                    }
                    report.failures.push(FailureDetail {
                        line,
                        kind: error.kind,
                        message: error.message,
                    });
                }
            }
        }

        Ok(report)
    }

    fn process_directive(&mut self, directive: WastDirective<'_>) -> std::result::Result<DirectiveOutcome, DirectiveError> {
        match directive {
            WastDirective::Module(mut module) => {
                let (name, bytes) = self.module_bytes(&mut module).map_err(|err| {
                    DirectiveError::directive("module", format!("compile failed: {}", err.message))
                })?;
                self.instantiate_module_bytes(name.as_deref(), &bytes)
                    .map_err(|err| {
                        DirectiveError::directive("module", format!("instantiate failed: {}", err.message))
                    })?;
                Ok(DirectiveOutcome::NonAssertion)
            }
            WastDirective::ModuleDefinition(mut module) => {
                let (name, bytes) = self.module_bytes(&mut module).map_err(|err| {
                    DirectiveError::directive(
                        "module_definition",
                        format!("compile failed: {}", err.message),
                    )
                })?;
                if let Some(name) = name {
                    self.module_definitions.insert(name, bytes);
                }
                Ok(DirectiveOutcome::NonAssertion)
            }
            WastDirective::ModuleInstance { instance, module, .. } => {
                let Some(module) = module else {
                    return Err(DirectiveError::directive(
                        "module_instance",
                        "unnamed module definitions are not supported",
                    ));
                };
                let bytes = self
                    .module_definitions
                    .get(module.name())
                    .cloned()
                    .ok_or_else(|| {
                        DirectiveError::directive(
                            "module_instance",
                            format!("missing module definition `{}`", module.name()),
                        )
                    })?;
                self.instantiate_module_bytes(instance.map(|id| id.name()), &bytes)
                    .map_err(|err| {
                        DirectiveError::directive(
                            "module_instance",
                            format!("instantiate failed: {}", err.message),
                        )
                    })?;
                Ok(DirectiveOutcome::NonAssertion)
            }
            WastDirective::Register { name, module, .. } => {
                let idx = self.resolve_instance(module).map_err(|err| {
                    DirectiveError::directive("register", err.message)
                })?;
                self.store.register(name, idx);
                Ok(DirectiveOutcome::NonAssertion)
            }
            WastDirective::Invoke(invoke) => {
                self.invoke(invoke).map_err(|err| {
                    DirectiveError::directive("invoke", err.message)
                })?;
                Ok(DirectiveOutcome::NonAssertion)
            }
            WastDirective::AssertMalformed { mut module, message, .. } => {
                let outcome = module
                    .encode()
                    .map_err(|err| RunnerError::new("decode", err.to_string()))
                    .and_then(|bytes| self.decode_module(&bytes));
                match outcome {
                    Ok(_) => Err(DirectiveError::assertion(
                        "assert_malformed",
                        format!("module unexpectedly decoded successfully; expected `{message}`"),
                    )),
                    Err(_) => Ok(DirectiveOutcome::AssertionPassed),
                }
            }
            WastDirective::AssertInvalid { mut module, message, .. } => {
                let outcome = self.compile_module(&mut module);
                match outcome {
                    Ok(_) => Err(DirectiveError::assertion(
                        "assert_invalid",
                        format!("module unexpectedly validated successfully; expected `{message}`"),
                    )),
                    Err(_) => Ok(DirectiveOutcome::AssertionPassed),
                }
            }
            WastDirective::AssertUnlinkable { module, message, .. } => {
                let mut quoted = QuoteWat::Wat(module);
                let (name, bytes) = self.module_bytes(&mut quoted).map_err(|err| {
                    DirectiveError::assertion("assert_unlinkable", err.message)
                })?;
                match self.instantiate_module_bytes(name.as_deref(), &bytes) {
                    Ok(_) => Err(DirectiveError::assertion(
                        "assert_unlinkable",
                        format!("module unexpectedly linked successfully; expected `{message}`"),
                    )),
                    Err(_) => Ok(DirectiveOutcome::AssertionPassed),
                }
            }
            WastDirective::AssertTrap { exec, message, .. } => {
                match self.execute(exec) {
                    Ok(values) => Err(DirectiveError::assertion(
                        "assert_trap",
                        format!("expected trap `{message}`, got {:?}", values),
                    )),
                    Err(err) => {
                        self.assert_message("assert_trap", &err, message)?;
                        Ok(DirectiveOutcome::AssertionPassed)
                    }
                }
            }
            WastDirective::AssertReturn { exec, results, .. } => {
                let actual = self.execute(exec).map_err(|err| {
                    DirectiveError::assertion("assert_return", err.message)
                })?;
                self.assert_results(&actual, &results)?;
                Ok(DirectiveOutcome::AssertionPassed)
            }
            WastDirective::AssertExhaustion { call, message, .. } => {
                match self.invoke(call) {
                    Ok(values) => Err(DirectiveError::assertion(
                        "assert_exhaustion",
                        format!("expected exhaustion `{message}`, got {:?}", values),
                    )),
                    Err(err) => {
                        self.assert_message("assert_exhaustion", &err, message)?;
                        Ok(DirectiveOutcome::AssertionPassed)
                    }
                }
            }
            WastDirective::AssertException { exec, .. } => {
                match self.execute(exec) {
                    Ok(values) => Err(DirectiveError::assertion(
                        "assert_exception",
                        format!("expected exception, got {:?}", values),
                    )),
                    Err(err) => {
                        if err.exception.is_some() {
                            Ok(DirectiveOutcome::AssertionPassed)
                        } else {
                            Err(DirectiveError::assertion(
                                "assert_exception",
                                format!("expected exception, got trap: {}", err.message),
                            ))
                        }
                    }
                }
            }
            WastDirective::AssertSuspension { .. }
            | WastDirective::Thread(..)
            | WastDirective::Wait { .. } => Ok(DirectiveOutcome::AssertionSkipped(
                "directive is not supported by the wasbi host-side runner".to_string(),
            )),
        }
    }

    // ─── Module compilation ─────────────────────────────────────────────

    fn module_bytes(&mut self, module: &mut QuoteWat<'_>) -> RunnerResult<(Option<String>, Vec<u8>)> {
        if !is_core_module(module) {
            return Err(RunnerError::new(
                "unsupported",
                "component model directives are not supported",
            ));
        }
        let name = module.name().map(|id| id.name().to_string());
        let bytes = module
            .encode()
            .map_err(|err| RunnerError::new("decode", err.to_string()))?;
        Ok((name, bytes))
    }

    fn compile_module(&mut self, module: &mut QuoteWat<'_>) -> RunnerResult<(Option<String>, WasmModule)> {
        let (name, bytes) = self.module_bytes(module)?;
        let decoded = self.decode_module(&bytes)?;
        Ok((name, decoded))
    }

    fn decode_module(&self, bytes: &[u8]) -> RunnerResult<WasmModule> {
        let mut module = crate::wasm::decoder::decode(bytes)
            .map_err(|err| RunnerError::new("decode", format!("{err:?}")))?;
        module.set_gc_enabled(module.gc_enabled() || self.gc_enabled);
        module.set_implicit_rec_enabled(self.gc_enabled);
        module.set_multi_memory_enabled(module.multi_memory_enabled() || self.multi_memory_enabled);
        module.set_reject_multi_table(self.reject_multi_table);
        crate::wasm::validator::validate(&module)
            .map_err(|err| {
                if self.verbose {
                    eprintln!("[DEBUG] validation error: {err:?}");
                }
                RunnerError::new("validation", format!("{err:?}"))
            })?;
        Ok(module)
    }

    // ─── Instantiation (delegated to Store) ─────────────────────────────

    fn instantiate_module_bytes(&mut self, name: Option<&str>, bytes: &[u8]) -> RunnerResult<usize> {
        let module = self.decode_module(bytes)?;
        if name.is_none() {
            self.anonymous_instances += 1;
        }
        let idx = self.store.instantiate(module, name)
            .map_err(|e| RunnerError::trap(e))?;
        self.current_instance = Some(idx);
        if name.is_some() {
            self.last_invoke_idx = Some(idx);
        }
        Ok(idx)
    }

    // ─── Instance resolution ────────────────────────────────────────────

    fn resolve_instance(&self, module: Option<Id<'_>>) -> RunnerResult<usize> {
        match module {
            Some(name) => self
                .store
                .lookup(name.name())
                .ok_or_else(|| RunnerError::new("link", format!("unknown instance `{}`", name.name()))),
            None => self
                .current_instance
                .ok_or_else(|| RunnerError::new("link", "no current instance available")),
        }
    }

    // ─── Execution ──────────────────────────────────────────────────────

    fn execute(&mut self, exec: WastExecute<'_>) -> RunnerResult<Vec<Value>> {
        match exec {
            WastExecute::Invoke(invoke) => self.invoke(invoke),
            WastExecute::Wat(Wat::Module(module)) => {
                let mut quoted = QuoteWat::Wat(Wat::Module(module));
                let (_name, bytes) = self.module_bytes(&mut quoted)?;
                self.instantiate_module_bytes(None, &bytes)?;
                Ok(Vec::new())
            }
            WastExecute::Get { module, global, .. } => {
                let value = self.get_global(module, global)?;
                Ok(vec![value])
            }
            _ => Err(RunnerError::new(
                "unsupported",
                "execution directive is not supported by the wasbi runner",
            )),
        }
    }

    fn invoke(&mut self, invoke: wast::WastInvoke<'_>) -> RunnerResult<Vec<Value>> {
        let idx = self.resolve_instance(invoke.module)?;
        self.last_invoke_idx = Some(idx);
        let args = self.values_from_args(&invoke.args)?;

        // Allocate externref args on the GC heap
        let args = self.allocate_extern_args(idx, &invoke.args, args)?;

        let result = self.store.call(idx, invoke.name, &args);
        self.collect_results(idx, result)
    }

    fn collect_results(&self, idx: usize, result: ExecResult) -> RunnerResult<Vec<Value>> {
        match result {
            ExecResult::Ok | ExecResult::Returned(_) => {
                // Read all return values from the stack (Store resets stack_ptr
                // before the call, so stack_slice contains exactly the returns).
                if let Some(inst) = self.store.instance(idx) {
                    Ok(inst.stack_slice().to_vec())
                } else {
                    Ok(vec![])
                }
            }
            ExecResult::Trap(err) => Err(RunnerError::trap(err)),
            ExecResult::OutOfFuel => Err(RunnerError::new("trap", "out of fuel")),
            ExecResult::Exception(tag, vals) => Err(RunnerError::exception(tag, vals)),
            ExecResult::HostCall(..) => Err(RunnerError::new("trap", "unresolved host call")),
        }
    }

    fn get_global(&mut self, module: Option<Id<'_>>, global_name: &str) -> RunnerResult<Value> {
        let idx = self.resolve_instance(module)?;
        self.store.get_global(idx, global_name).ok_or_else(|| {
            RunnerError::new("link", format!("missing exported global `{global_name}`"))
        })
    }

    // ─── Externref allocation ───────────────────────────────────────────

    fn allocate_extern_args(&mut self, idx: usize, wast_args: &[wast::WastArg<'_>], mut args: Vec<Value>) -> RunnerResult<Vec<Value>> {
        use crate::wasm::runtime::GcObject;
        if !self.gc_enabled {
            return Ok(args);
        }
        if let Some(inst) = self.store.instance_mut(idx) {
            for (i, wast_arg) in wast_args.iter().enumerate() {
                if let wast::WastArg::Core(core_arg) = wast_arg {
                    match core_arg {
                        WastArgCore::RefExtern(_) | WastArgCore::RefHost(_) => {
                            if i < args.len() && !matches!(args[i], Value::NullRef) {
                                let heap_idx = inst.gc_heap().len() as u32;
                                inst.gc_heap_mut().push(GcObject::Externalized { value: args[i] });
                                args[i] = Value::GcRef(heap_idx);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(args)
    }

    // ─── Value conversion ───────────────────────────────────────────────

    fn values_from_args(&self, args: &[wast::WastArg<'_>]) -> RunnerResult<Vec<Value>> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                wast::WastArg::Core(arg) => values.push(self.value_from_arg(arg)?),
                _ => {
                    return Err(RunnerError::new(
                        "unsupported",
                        "component-model arguments are not supported",
                    ));
                }
            }
        }
        Ok(values)
    }

    fn value_from_arg(&self, arg: &WastArgCore<'_>) -> RunnerResult<Value> {
        match arg {
            WastArgCore::I32(v) => Ok(Value::I32(*v)),
            WastArgCore::I64(v) => Ok(Value::I64(*v)),
            WastArgCore::F32(v) => Ok(Value::F32(f32::from_bits(v.bits))),
            WastArgCore::F64(v) => Ok(Value::F64(f64::from_bits(v.bits))),
            WastArgCore::V128(v) => Ok(Value::V128(V128(v.to_le_bytes()))),
            WastArgCore::RefNull(_) => Ok(Value::NullRef),
            WastArgCore::RefExtern(v) => Ok(Value::I32(*v as i32)),
            WastArgCore::RefHost(v) => Ok(Value::I32(*v as i32)),
        }
    }

    // ─── Assertion helpers ──────────────────────────────────────────────

    fn assert_message(
        &self,
        kind: &'static str,
        err: &RunnerError,
        expected: &str,
    ) -> std::result::Result<(), DirectiveError> {
        if err.message.contains(expected) {
            Ok(())
        } else {
            Err(DirectiveError::assertion(
                kind,
                format!("expected message `{expected}`, got `{}` ({})", err.message, err.kind),
            ))
        }
    }

    fn assert_results(
        &self,
        actual: &[Value],
        expected: &[WastRet<'_>],
    ) -> std::result::Result<(), DirectiveError> {
        if actual.len() != expected.len() {
            return Err(DirectiveError::assertion(
                "assert_return",
                format!(
                    "result count mismatch; expected {}, got {}",
                    expected.len(),
                    actual.len()
                ),
            ));
        }

        for (actual, expected) in actual.iter().zip(expected) {
            self.assert_result(actual, expected)?;
        }
        Ok(())
    }

    fn assert_result(
        &self,
        actual: &Value,
        expected: &WastRet<'_>,
    ) -> std::result::Result<(), DirectiveError> {
        match expected {
            WastRet::Core(expected) => self.assert_result_core(actual, expected),
            _ => Err(DirectiveError::assertion(
                "assert_return",
                "component-model results are not supported",
            )),
        }
    }

    /// Unwrap a GcRef pointing to an Externalized object to its inner value.
    fn unwrap_externref(&self, val: &Value) -> Value {
        use crate::wasm::runtime::GcObject;
        if let Value::GcRef(idx) = val {
            let inst_idx = self.last_invoke_idx.or(self.current_instance);
            if let Some(inst_idx) = inst_idx {
                if let Some(inst) = self.store.instance(inst_idx) {
                    let mut current_idx = *idx as usize;
                    for _ in 0..10 {
                        if current_idx < inst.gc_heap().len() {
                            match &inst.gc_heap()[current_idx] {
                                GcObject::Externalized { value } | GcObject::Internalized { value } => {
                                    match value {
                                        Value::GcRef(inner) => { current_idx = *inner as usize; continue; }
                                        other => return *other,
                                    }
                                }
                                _ => return *val,
                            }
                        }
                        break;
                    }
                }
            }
        }
        *val
    }

    fn assert_result_core(
        &self,
        actual: &Value,
        expected: &WastRetCore<'_>,
    ) -> std::result::Result<(), DirectiveError> {
        match expected {
            WastRetCore::Either(options) => {
                for option in options {
                    if self.assert_result_core(actual, option).is_ok() {
                        return Ok(());
                    }
                }
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("none of the `either` alternatives matched actual value {actual:?}"),
                ))
            }
            WastRetCore::I32(expected) => match actual {
                Value::I32(value) if value == expected => Ok(()),
                _ => Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected i32 {expected}, got {actual:?}"),
                )),
            },
            WastRetCore::I64(expected) => match actual {
                Value::I64(value) if value == expected => Ok(()),
                _ => Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected i64 {expected}, got {actual:?}"),
                )),
            },
            WastRetCore::F32(expected) => match actual {
                Value::F32(value) => f32_matches(*value, expected),
                _ => Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected f32 result, got {actual:?}"),
                )),
            },
            WastRetCore::F64(expected) => match actual {
                Value::F64(value) => f64_matches(*value, expected),
                _ => Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected f64 result, got {actual:?}"),
                )),
            },
            WastRetCore::V128(expected) => match actual {
                Value::V128(value) => v128_matches(*value, expected),
                _ => Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected v128 result, got {actual:?}"),
                )),
            },
            WastRetCore::RefNull(_) => {
                match actual {
                    Value::I32(-1) => Ok(()),
                    Value::I32(v) if *v < 0 => Ok(()),
                    Value::NullRef => Ok(()),
                    _ => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected ref.null, got {actual:?}"),
                    )),
                }
            }
            WastRetCore::RefExtern(Some(v)) => {
                let unwrapped = self.unwrap_externref(actual);
                match unwrapped {
                    Value::I32(a) if a as u32 == *v => Ok(()),
                    _ => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected ref.extern {v}, got {actual:?}"),
                    )),
                }
            }
            WastRetCore::RefExtern(None) => {
                match actual {
                    Value::NullRef | Value::I32(-1) => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected ref.extern (non-null), got {actual:?}"),
                    )),
                    _ => Ok(()),
                }
            }
            WastRetCore::RefFunc(None) => {
                match actual {
                    Value::I32(v) if *v >= 0 => Ok(()),
                    _ => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected ref.func (non-null), got {actual:?}"),
                    )),
                }
            }
            WastRetCore::RefFunc(Some(_)) => {
                match actual {
                    Value::I32(v) if *v >= 0 => Ok(()),
                    _ => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected ref.func, got {actual:?}"),
                    )),
                }
            }
            WastRetCore::RefI31 | WastRetCore::RefI31Shared => {
                match actual {
                    Value::NullRef => Err(DirectiveError::assertion(
                        "assert_return",
                        "expected non-null i31 reference, got null",
                    )),
                    _ => Ok(()),
                }
            }
            WastRetCore::RefAny | WastRetCore::RefEq => {
                match actual {
                    Value::NullRef => Err(DirectiveError::assertion(
                        "assert_return",
                        "expected non-null reference, got null",
                    )),
                    _ => Ok(()),
                }
            }
            WastRetCore::RefArray => {
                match actual {
                    Value::GcRef(_) | Value::I32(_) => Ok(()),
                    Value::NullRef => Err(DirectiveError::assertion(
                        "assert_return",
                        "expected non-null array reference, got null",
                    )),
                    _ => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected array reference, got {actual:?}"),
                    )),
                }
            }
            WastRetCore::RefStruct => {
                match actual {
                    Value::GcRef(_) | Value::I32(_) => Ok(()),
                    Value::NullRef => Err(DirectiveError::assertion(
                        "assert_return",
                        "expected non-null struct reference, got null",
                    )),
                    _ => Err(DirectiveError::assertion(
                        "assert_return",
                        format!("expected struct reference, got {actual:?}"),
                    )),
                }
            }
            WastRetCore::RefHost(_) => {
                match actual {
                    Value::NullRef | Value::I32(-1) => Err(DirectiveError::assertion(
                        "assert_return",
                        "expected non-null host reference, got null",
                    )),
                    _ => Ok(()),
                }
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Spectest module builder
// ═══════════════════════════════════════════════════════════════════════════

/// Build a minimal WASM module that provides the spectest globals, memory, and table.
fn build_spectest_module() -> Vec<u8> {
    let mut wasm = Vec::new();
    // Magic + version
    wasm.extend_from_slice(b"\x00asm");
    wasm.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);

    // Sections must be in order: table(4), memory(5), global(6), export(7)

    // === Table section (section 4) ===
    // 2 tables: funcref min=10 max=20, table64 funcref min=0 max=0
    {
        let mut tables = Vec::new();
        encode_u32(&mut tables, 2); // count

        // table 0: funcref, min=10, max=20
        tables.push(0x70); // funcref
        tables.push(0x01); // has_max flag
        encode_u32(&mut tables, 10); // min
        encode_u32(&mut tables, 20); // max

        // table 1: table64 funcref, min=0, max=0
        // Encode as: 0x70 (funcref) with table64 flag (0x04 | 0x01 = 0x05)
        tables.push(0x70); // funcref
        tables.push(0x05); // flags: has_max (0x01) | table64 (0x04)
        encode_u32(&mut tables, 0); // min (i64-encoded as LEB128)
        encode_u32(&mut tables, 0); // max

        wasm.push(0x04); // section id = Table
        encode_u32(&mut wasm, tables.len() as u32);
        wasm.extend_from_slice(&tables);
    }

    // === Memory section (section 5) ===
    // 2 memories: regular min=1 max=2, shared min=1 max=2
    {
        let mut mems = Vec::new();
        encode_u32(&mut mems, 2); // count

        // memory 0: regular, min=1, max=2
        mems.push(0x01); // has_max flag
        encode_u32(&mut mems, 1); // min
        encode_u32(&mut mems, 2); // max

        // memory 1: shared, min=1, max=2
        mems.push(0x03); // has_max flag (0x01) | shared flag (0x02)
        encode_u32(&mut mems, 1); // min
        encode_u32(&mut mems, 2); // max

        wasm.push(0x05); // section id = Memory
        encode_u32(&mut wasm, mems.len() as u32);
        wasm.extend_from_slice(&mems);
    }

    // === Global section (section 6) ===
    // 6 globals: global_i32=666, global_i64=666, global_f32=666.6, global_f64=666.6,
    //            global_funcref=null, global_externref=null
    {
        let mut globals = Vec::new();
        let count = 6u32;
        encode_u32(&mut globals, count);

        // global_i32: i32, immutable, value 666
        globals.push(0x7F); // i32
        globals.push(0x00); // immutable
        globals.push(0x41); // i32.const
        encode_i32(&mut globals, 666);
        globals.push(0x0B); // end

        // global_i64: i64, immutable, value 666
        globals.push(0x7E); // i64
        globals.push(0x00); // immutable
        globals.push(0x42); // i64.const
        encode_i64(&mut globals, 666);
        globals.push(0x0B); // end

        // global_f32: f32, immutable, value 666.6
        globals.push(0x7D); // f32
        globals.push(0x00); // immutable
        globals.push(0x43); // f32.const
        globals.extend_from_slice(&f32::from_bits(0x4426_a666).to_le_bytes());
        globals.push(0x0B); // end

        // global_f64: f64, immutable, value 666.6
        globals.push(0x7C); // f64
        globals.push(0x00); // immutable
        globals.push(0x44); // f64.const
        globals.extend_from_slice(&f64::from_bits(0x4084_d4cc_cccc_cccd).to_le_bytes());
        globals.push(0x0B); // end

        // global_funcref: funcref, immutable, null
        globals.push(0x70); // funcref
        globals.push(0x00); // immutable
        globals.push(0xD0); // ref.null
        globals.push(0x70); // funcref
        globals.push(0x0B); // end

        // global_externref: externref, immutable, null
        globals.push(0x6F); // externref
        globals.push(0x00); // immutable
        globals.push(0xD0); // ref.null
        globals.push(0x6F); // externref
        globals.push(0x0B); // end

        wasm.push(0x06); // section id = Global
        encode_u32(&mut wasm, globals.len() as u32);
        wasm.extend_from_slice(&globals);
    }

    // === Export section (section 7) ===
    {
        let mut exports = Vec::new();
        let export_list: &[(&str, u8, u32)] = &[
            ("global_i32", 0x03, 0),     // global export
            ("global_i64", 0x03, 1),
            ("global_f32", 0x03, 2),
            ("global_f64", 0x03, 3),
            ("global_funcref", 0x03, 4),
            ("global_externref", 0x03, 5),
            ("memory", 0x02, 0),         // memory export
            ("table", 0x01, 0),          // table export
            ("table64", 0x01, 1),        // table64 export
        ];
        encode_u32(&mut exports, export_list.len() as u32);
        for (name, kind, idx) in export_list {
            encode_u32(&mut exports, name.len() as u32);
            exports.extend_from_slice(name.as_bytes());
            exports.push(*kind);
            encode_u32(&mut exports, *idx);
        }

        wasm.push(0x07); // section id = Export
        encode_u32(&mut wasm, exports.len() as u32);
        wasm.extend_from_slice(&exports);
    }

    wasm
}

fn encode_u32(buf: &mut Vec<u8>, mut val: u32) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        if val == 0 {
            buf.push(byte);
            return;
        }
        buf.push(byte | 0x80);
    }
}

fn encode_i32(buf: &mut Vec<u8>, mut val: i32) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        if (val == 0 && byte & 0x40 == 0) || (val == -1 && byte & 0x40 != 0) {
            buf.push(byte);
            return;
        }
        buf.push(byte | 0x80);
    }
}

fn encode_i64(buf: &mut Vec<u8>, mut val: i64) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        if (val == 0 && byte & 0x40 == 0) || (val == -1 && byte & 0x40 != 0) {
            buf.push(byte);
            return;
        }
        buf.push(byte | 0x80);
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// File collection + utility functions
// ═══════════════════════════════════════════════════════════════════════════

pub fn collect_wast_files(path: &Path) -> Result<Vec<PathBuf>> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("failed to stat {}", path.display()))?;
    if metadata.is_file() {
        if path.extension().and_then(|ext| ext.to_str()) == Some("wast") {
            return Ok(vec![path.to_path_buf()]);
        }
        bail!("{} is not a .wast file", path.display());
    }

    let mut files = Vec::new();
    collect_wast_files_recursive(path, &mut files)
        .with_context(|| format!("failed to read directory {}", path.display()))?;
    Ok(files)
}

fn collect_wast_files_recursive(path: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let entry_path = entry.path();
        let metadata = fs::metadata(&entry_path)?;
        if metadata.is_dir() {
            collect_wast_files_recursive(&entry_path, out)?;
        } else if entry_path.extension().and_then(|ext| ext.to_str()) == Some("wast") {
            out.push(entry_path);
        }
    }
    Ok(())
}

fn annotate_wast_error(mut err: wast::Error, path: &Path, text: &str) -> anyhow::Error {
    err.set_path(path);
    err.set_text(text);
    anyhow!(err)
}

fn is_core_module(module: &QuoteWat<'_>) -> bool {
    matches!(module, QuoteWat::Wat(Wat::Module(_)) | QuoteWat::QuoteModule(..))
}

fn trap_message(err: &WasmError) -> String {
    match err {
        WasmError::DivisionByZero => "integer divide by zero".to_string(),
        WasmError::IntegerOverflow => "integer overflow".to_string(),
        WasmError::InvalidConversionToInteger => "invalid conversion to integer".to_string(),
        WasmError::MemoryOutOfBounds => "out of bounds memory access".to_string(),
        WasmError::CallStackOverflow | WasmError::StackOverflow => {
            "call stack exhausted".to_string()
        }
        WasmError::UnreachableExecuted => "unreachable".to_string(),
        WasmError::UndefinedElement => "undefined element".to_string(),
        WasmError::UninitializedElement(idx) => format!("uninitialized element {idx}"),
        WasmError::IndirectCallTypeMismatch => "indirect call type mismatch".to_string(),
        WasmError::ImmutableGlobal => "global is immutable".to_string(),
        WasmError::TableIndexOutOfBounds => "out of bounds table access".to_string(),
        WasmError::FloatsDisabled => "floats disabled".to_string(),
        WasmError::UnsupportedProposal => "unsupported proposal".to_string(),
        WasmError::UnalignedAtomic => "unaligned atomic".to_string(),
        WasmError::NullFunctionReference => "null function reference".to_string(),
        WasmError::NullReference => "null reference".to_string(),
        WasmError::NullI31Reference => "null i31 reference".to_string(),
        WasmError::NullStructReference => "null structure reference".to_string(),
        WasmError::NullArrayReference => "null array reference".to_string(),
        WasmError::ArrayOutOfBounds => "out of bounds array access".to_string(),
        WasmError::CastFailure => "cast failure".to_string(),
        WasmError::UncaughtException => "unhandled exception".to_string(),
        WasmError::MultipleTables => "multiple tables".to_string(),
        WasmError::OutOfBounds => "out of bounds".to_string(),
        other => format!("{other:?}"),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Float and V128 matching helpers
// ═══════════════════════════════════════════════════════════════════════════

fn f32_matches(actual: f32, expected: &NanPattern<F32>) -> std::result::Result<(), DirectiveError> {
    let actual_bits = actual.to_bits();
    match expected {
        NanPattern::CanonicalNan => {
            const CANONICAL_NAN: u32 = 0x7FC0_0000;
            if (actual_bits & 0x7FFF_FFFF) == CANONICAL_NAN {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected canonical NaN, got {actual:?} (0x{actual_bits:08x})"),
                ))
            }
        }
        NanPattern::ArithmeticNan => {
            const EXPONENT_MASK: u32 = 0x7F80_0000;
            const QUIET_BIT: u32 = 0x0040_0000;
            let is_nan = (actual_bits & EXPONENT_MASK) == EXPONENT_MASK;
            let is_quiet = (actual_bits & QUIET_BIT) == QUIET_BIT;
            if is_nan && is_quiet {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected arithmetic NaN, got {actual:?} (0x{actual_bits:08x})"),
                ))
            }
        }
        NanPattern::Value(expected) => {
            if actual_bits == expected.bits {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!(
                        "expected {:?} (0x{:08x}), got {:?} (0x{:08x})",
                        f32::from_bits(expected.bits),
                        expected.bits,
                        actual,
                        actual_bits
                    ),
                ))
            }
        }
    }
}

fn f64_matches(actual: f64, expected: &NanPattern<F64>) -> std::result::Result<(), DirectiveError> {
    let actual_bits = actual.to_bits();
    match expected {
        NanPattern::CanonicalNan => {
            const CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;
            if (actual_bits & 0x7fff_ffff_ffff_ffff) == CANONICAL_NAN {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected canonical NaN, got {actual:?} (0x{actual_bits:016x})"),
                ))
            }
        }
        NanPattern::ArithmeticNan => {
            const EXPONENT_MASK: u64 = 0x7FF0_0000_0000_0000;
            const QUIET_BIT: u64 = 0x0008_0000_0000_0000;
            let is_nan = (actual_bits & EXPONENT_MASK) == EXPONENT_MASK;
            let is_quiet = (actual_bits & QUIET_BIT) == QUIET_BIT;
            if is_nan && is_quiet {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected arithmetic NaN, got {actual:?} (0x{actual_bits:016x})"),
                ))
            }
        }
        NanPattern::Value(expected) => {
            if actual_bits == expected.bits {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!(
                        "expected {:?} (0x{:016x}), got {:?} (0x{:016x})",
                        f64::from_bits(expected.bits),
                        expected.bits,
                        actual,
                        actual_bits
                    ),
                ))
            }
        }
    }
}

fn v128_matches(actual: V128, expected: &V128Pattern) -> std::result::Result<(), DirectiveError> {
    match expected {
        V128Pattern::I8x16(expected) => {
            let lanes = actual.as_i8x16();
            if &lanes == expected {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected {:?}, got {:?}", expected, lanes),
                ))
            }
        }
        V128Pattern::I16x8(expected) => {
            let lanes = actual.as_i16x8();
            if &lanes == expected {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected {:?}, got {:?}", expected, lanes),
                ))
            }
        }
        V128Pattern::I32x4(expected) => {
            let lanes = actual.as_i32x4();
            if &lanes == expected {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected {:?}, got {:?}", expected, lanes),
                ))
            }
        }
        V128Pattern::I64x2(expected) => {
            let lanes = actual.as_i64x2();
            if &lanes == expected {
                Ok(())
            } else {
                Err(DirectiveError::assertion(
                    "assert_return",
                    format!("expected {:?}, got {:?}", expected, lanes),
                ))
            }
        }
        V128Pattern::F32x4(expected) => {
            let lanes = actual.as_f32x4();
            for (idx, expected) in expected.iter().enumerate() {
                f32_matches(lanes[idx], expected).map_err(|err| {
                    DirectiveError::assertion(
                        "assert_return",
                        format!("v128 lane {idx}: {}", err.message),
                    )
                })?;
            }
            Ok(())
        }
        V128Pattern::F64x2(expected) => {
            let lanes = actual.as_f64x2();
            for (idx, expected) in expected.iter().enumerate() {
                f64_matches(lanes[idx], expected).map_err(|err| {
                    DirectiveError::assertion(
                        "assert_return",
                        format!("v128 lane {idx}: {}", err.message),
                    )
                })?;
            }
            Ok(())
        }
    }
}

//! Legacy exception handling text preprocessor.
//!
//! Transforms folded `(try (do ...) (catch ...) ...)` syntax into the flat
//! `try_table` form that the `wast` crate and wasbi engine understand.

/// Preprocess legacy exception handling syntax that the `wast` crate can't parse.
/// Transforms folded `(try (do ...) (catch ...) ...)` into flat form:
///   `try ... catch $tag ... catch_all ... end`
/// Also handles `(delegate ...)` which ends a try without `end`.
pub(crate) fn preprocess_legacy_eh(input: &str) -> String {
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

//! A small Rust source lexer for the source-scan guards (D-443): `ancestry_invariants` (one ancestry
//! walk) and `chat_policy_choke_point` (one chat policy). Comments and string contents are blanked
//! so code is only ever read from code, and inline `#[cfg(test)] mod` blocks can be removed.

use std::path::{Path, PathBuf};

pub fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// A Rust source file split for the guard (D-443). `code` is the text with every comment and the
/// contents of every string literal blanked (same positions, newlines kept), so braces and keywords
/// are only ever read from code; `strings` are the `(start, end)` char ranges of literal contents.
pub struct Lexed {
    pub chars: Vec<char>,
    pub code: Vec<char>,
    pub strings: Vec<(usize, usize)>,
}

pub fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn blank(code: &mut [char], from: usize, to: usize) {
    let to = to.min(code.len());
    for c in code.iter_mut().take(to).skip(from) {
        if *c != '\n' {
            *c = ' ';
        }
    }
}

pub fn lex(text: &str) -> Lexed {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut code = chars.clone();
    let mut strings = Vec::new();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            let start = i;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            blank(&mut code, start, i);
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let start = i;
            let mut depth = 0usize;
            while i < n {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            blank(&mut code, start, i);
            continue;
        }
        // raw strings: r"…", r#"…"#, br"…", cr"…" (the `r` must start a token; `b`/`c` prefix it)
        let prefixed = i >= 1 && matches!(chars[i - 1], 'b' | 'c') && (i == 1 || !is_ident(chars[i - 2]));
        let starts_token = i == 0 || !is_ident(chars[i - 1]) || prefixed;
        if c == 'r' && starts_token {
            let mut j = i + 1;
            let mut hashes = 0;
            while j < n && chars[j] == '#' {
                hashes += 1;
                j += 1;
            }
            if j < n && chars[j] == '"' {
                let start = j + 1;
                let mut k = start;
                while k < n && !(chars[k] == '"' && (0..hashes).all(|h| chars.get(k + 1 + h) == Some(&'#'))) {
                    k += 1;
                }
                strings.push((start, k.min(n)));
                blank(&mut code, start, k);
                i = (k + 1 + hashes).min(n);
                continue;
            }
        }
        if c == '"' {
            let start = i + 1;
            let mut k = start;
            while k < n && chars[k] != '"' {
                if chars[k] == '\\' {
                    k += 1;
                }
                k += 1;
            }
            let end = k.min(n);
            strings.push((start, end));
            blank(&mut code, start, end);
            i = end + 1;
            continue;
        }
        if c == '\'' {
            // a char literal ('x', '\n', '{'); anything else is a lifetime
            if chars.get(i + 1) == Some(&'\\') {
                // every escape (\\, \', \n, \xNN, \u{…}) has at least one char after the `\`, so the
                // closing quote is at least at i + 3: scanning from i + 2 stops on the escaped `'` of
                // `'\''` itself and leaves that literal's closing quote unread (D3 merge review 3).
                let mut k = (i + 3).min(n);
                while k < n && chars[k] != '\'' {
                    k += 1;
                }
                blank(&mut code, i + 1, k);
                i = k + 1;
                continue;
            }
            if chars.get(i + 2) == Some(&'\'') {
                blank(&mut code, i + 1, i + 2);
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    Lexed { chars, code, strings }
}

/// The index just past the `}` matching the `{` at `open` (or the end of the file).
pub fn block_end(code: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, c) in code.iter().enumerate().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

pub fn skip_ws(code: &[char], mut i: usize) -> usize {
    while i < code.len() && code[i].is_whitespace() {
        i += 1;
    }
    i
}

pub fn starts_with_at(code: &[char], i: usize, word: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    code.len() >= i + w.len() && code[i..i + w.len()] == w[..]
}

/// Every occurrence of `word` in `code` that stands alone as a token.
pub fn keyword_at(code: &[char], word: &str) -> Vec<usize> {
    let len = word.chars().count();
    (0..code.len())
        .filter(|&i| {
            starts_with_at(code, i, word)
                && (i == 0 || !is_ident(code[i - 1]))
                && code.get(i + len).is_none_or(|c| !is_ident(*c))
        })
        .collect()
}

/// The char ranges of `#[cfg(test)] mod name { … }` blocks (inline test modules). Only modules
/// are excluded: any other `#[cfg(test)]` item (a `use`, a helper fn) is still scanned.
pub fn test_module_ranges(code: &[char]) -> Vec<(usize, usize)> {
    let attr: Vec<char> = "#[cfg(test)]".chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + attr.len() <= code.len() {
        if code[i..i + attr.len()] != attr[..] {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = skip_ws(code, i + attr.len());
        // further attributes, then `pub` / `pub(…)`
        while j < code.len() && code[j] == '#' {
            while j < code.len() && code[j] != ']' {
                j += 1;
            }
            j = skip_ws(code, j + 1);
        }
        if starts_with_at(code, j, "pub") {
            j += 3;
            if code.get(j) == Some(&'(') {
                while j < code.len() && code[j] != ')' {
                    j += 1;
                }
                j += 1;
            }
            j = skip_ws(code, j);
        }
        if starts_with_at(code, j, "mod") && code.get(j + 3).is_some_and(|c| c.is_whitespace()) {
            let mut k = skip_ws(code, j + 3);
            while k < code.len() && is_ident(code[k]) {
                k += 1;
            }
            k = skip_ws(code, k);
            if code.get(k) == Some(&'{') {
                let end = block_end(code, k);
                out.push((start, end));
                i = end;
                continue;
            }
        }
        i += attr.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string_at(lexed: &Lexed, n: usize) -> String {
        let (s, e) = lexed.strings[n];
        lexed.chars[s..e].iter().collect()
    }

    /// A C raw string (`cr"…"`, `cr#"…"#`) is one literal, as `r"…"` is. Read as an ordinary
    /// string, its `\"` pairs with the next literal's opening quote and blanks the code between
    /// them, which hid violations from every guard sharing this lexer (D7 r4).
    #[test]
    fn a_c_raw_string_is_one_literal() {
        let text = r##"const A: &CStr = cr"\";
const B: &CStr = cr#"\"#;
let x = 1;
"##;
        let lexed = lex(text);
        assert_eq!(lexed.strings.len(), 2, "{:?}", lexed.strings);
        assert_eq!(string_at(&lexed, 0), "\\");
        assert_eq!(string_at(&lexed, 1), "\\");
        let code: String = lexed.code.iter().collect();
        assert!(code.contains("let x = 1;"), "code after a C raw string must stay code: {code}");
    }
}

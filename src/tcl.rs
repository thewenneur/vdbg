//! Tcl, for `.do` scripts and the command line of the simulator: the language, and the
//! commands of Tcl that scripts written for ModelSim use.
//!
//! shortcut: every value is a string, parsed again each time it is used; fast enough to
//! drive a simulation, compile scripts to a tree if a script ever computes for long.
//! Not there: namespaces, dictionaries, file channels (`open`), `scan`.

use std::collections::HashMap;

/// How a command ends when it does not just give a value.
#[derive(Debug)]
pub enum Flow {
    Error(String),
    Return(String),
    Break,
    Continue,
    /// `exit`, or `quit` of the host: the code of the process.
    Exit(u8),
}

pub type Res = Result<String, Flow>;

fn error<T>(message: impl Into<String>) -> Result<T, Flow> {
    Err(Flow::Error(message.into()))
}

fn usage<T>(text: &str) -> Result<T, Flow> {
    error(format!("wrong # args: should be \"{text}\""))
}

/// What runs the commands that are not of Tcl, and shows what scripts print.
pub trait Host {
    /// A command of the host; `None` when it is not one.
    fn command(&mut self, tcl: &mut Interp, name: &str, args: &[String]) -> Option<Res>;
    /// What `puts` writes.
    fn put(&mut self, text: &str);
    /// A command of a script run with `eval_top` failed: whether to go on with the next one.
    fn failed(&mut self, _message: &str) -> bool {
        false
    }
}

enum Slot {
    Value(String),
    /// `upvar`, `global`: the variable of another level.
    Link(usize, String),
}

/// The commands of Tcl that this interpreter has.
pub const COMMANDS: [&str; 63] = [
    "glob", "dict", "scan", "open", "close", "gets", "read", "eof", "flush", "regexp", "regsub",
    "after", "append", "array", "break", "catch", "cd", "clock", "concat", "continue", "error",
    "eval", "exec", "exit", "expr", "file", "for", "foreach", "format", "global", "if", "incr",
    "info", "join", "lappend", "lassign", "lindex", "linsert", "list", "llength", "lrange",
    "lreverse", "lsearch", "lsort", "package", "proc", "puts", "pwd", "rename", "return", "set",
    "source", "split", "string", "subst", "switch", "unset", "uplevel", "upvar", "variable",
    "while", "lrepeat", "lreplace",
];

pub struct Interp {
    /// The variables of each level, and the level it was called from. Level 0 is global.
    frames: Vec<(HashMap<String, Slot>, usize)>,
    level: usize,
    procs: HashMap<String, (Vec<String>, String)>,
    /// Above 0, code is read but not run: the side of `&&` that is not needed, the rest of
    /// a command that failed.
    skip: u32,
    depth: u32,
    /// Whether a top-level command shows what it returns, as ModelSim's transcript does;
    /// `quietly` turns it off for one command.
    pub echo: bool,
    /// The files that `open` returned, by channel name, and whether a read met their end.
    files: HashMap<String, (std::io::BufReader<std::fs::File>, bool)>,
    /// The file that `source` or `do` is reading, as it was named: `info script`.
    pub script: String,
}

impl Default for Interp {
    fn default() -> Self {
        Interp {
            frames: vec![(HashMap::new(), 0)],
            level: 0,
            procs: HashMap::new(),
            skip: 0,
            depth: 0,
            echo: true,
            files: HashMap::new(),
            script: String::new(),
        }
    }
}

/// The elements of a list.
pub fn list(text: &str) -> Result<Vec<String>, Flow> {
    let s: Vec<char> = text.chars().collect();
    let (mut out, mut p) = (vec![], 0);
    loop {
        while p < s.len() && s[p].is_whitespace() {
            p += 1;
        }
        if p >= s.len() {
            return Ok(out);
        }
        let mut word = String::new();
        match s[p] {
            '{' => word = braced(&s, &mut p)?,
            quote => {
                let quoted = quote == '"';
                p += quoted as usize;
                while p < s.len()
                    && if quoted {
                        s[p] != '"'
                    } else {
                        !s[p].is_whitespace()
                    }
                {
                    match s[p] {
                        '\\' => word.push_str(&escape(&s, &mut p)),
                        c => {
                            word.push(c);
                            p += 1;
                        }
                    }
                }
                if quoted && p >= s.len() {
                    return error("unmatched open quote in list");
                }
                p += quoted as usize;
            }
        }
        out.push(word);
    }
}

/// A path with the home directory for a leading `~`, as Tcl and a shell read it.
// shortcut: `~` and `~/...` only; `~user` stays as written.
pub fn home(path: &str) -> String {
    let home = std::env::var("HOME").or(std::env::var("USERPROFILE"));
    match (path.strip_prefix('~'), home) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            format!("{home}{rest}")
        }
        _ => path.to_string(),
    }
}

/// The files that a name with `*`, `?` or `[..]` in any of its parts stands for, in order;
/// the name itself (with its `~` replaced) when it has none of them, when a file has that
/// very name, or when nothing matches: the error then says which.
pub fn files(pattern: &str) -> Vec<String> {
    let pattern = home(pattern);
    let wild = |part: &str| part.contains(['*', '?', '[']);
    if !wild(&pattern) || std::path::Path::new(&pattern).exists() {
        return vec![pattern];
    }
    // The paths that match so far, one part of the pattern after the other.
    let mut found = vec![std::path::PathBuf::new()];
    for part in std::path::Path::new(&pattern).components() {
        let part = part.as_os_str().to_string_lossy();
        if !wild(&part) {
            found.iter_mut().for_each(|path| path.push(&*part));
            continue;
        }
        let inside = |dir: &std::path::PathBuf| {
            let here = std::path::Path::new(".");
            let read = std::fs::read_dir(if dir.as_os_str().is_empty() {
                here
            } else {
                dir
            });
            let names = (read.into_iter().flatten().flatten())
                .filter_map(|e| e.file_name().into_string().ok());
            // A name that starts with a dot is asked for with one.
            let mut names: Vec<String> = names
                .filter(|n| glob(&part, n, false) && (part.starts_with('.') || !n.starts_with('.')))
                .collect();
            names.sort();
            names.into_iter().map(|n| dir.join(n)).collect::<Vec<_>>()
        };
        found = found.iter().flat_map(inside).collect();
    }
    found.retain(|path| path.exists());
    if found.is_empty() {
        return vec![pattern];
    }
    found.iter().map(|p| p.display().to_string()).collect()
}

/// A list of these elements, quoted as Tcl quotes them.
pub fn join(items: &[String]) -> String {
    let quote = |(i, item): (usize, &String)| -> String {
        let braces = item.is_empty()
            || item.starts_with(['{', '"'])
            || i == 0 && item.starts_with('#')
            || item
                .chars()
                .any(|c| c.is_whitespace() || "[$;\\".contains(c));
        let (mut depth, mut unmatched) = (0i32, false);
        let mut chars = item.chars();
        while let Some(c) = chars.next() {
            depth += (c == '{') as i32 - (c == '}') as i32;
            unmatched |= depth < 0 || c == '\\' && chars.next().is_none();
        }
        unmatched |= depth != 0;
        if braces && !unmatched {
            return format!("{{{item}}}");
        }
        let mut out = String::new();
        for (at, c) in item.chars().enumerate() {
            match c {
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '{' | '}' if !unmatched => out.push(c),
                '#' if at > 0 || i > 0 => out.push(c),
                c if c.is_whitespace() || "[]$;\\\"{}#".contains(c) => out.extend(['\\', c]),
                c => out.push(c),
            }
        }
        out
    };
    let quoted: Vec<String> = items.iter().enumerate().map(quote).collect();
    quoted.join(" ")
}

/// Whether a text is whole commands: no brace, bracket or quote left open.
pub fn complete(text: &str) -> bool {
    let mut tcl = Interp {
        skip: 1,
        ..Interp::default()
    };
    struct Nothing;
    impl Host for Nothing {
        fn command(&mut self, _: &mut Interp, _: &str, _: &[String]) -> Option<Res> {
            None
        }
        fn put(&mut self, _: &str) {}
    }
    tcl.eval(&mut Nothing, text).is_ok()
}

/// The text between the brace at `p` and the one that closes it.
fn braced(s: &[char], p: &mut usize) -> Result<String, Flow> {
    let (mut depth, mut out) = (0, String::new());
    loop {
        match s.get(*p) {
            None => return error("missing close-brace"),
            Some('\\') if s.get(*p + 1) == Some(&'\n') => {
                // A line that goes on: one space.
                *p += 2;
                while s.get(*p).is_some_and(|c| *c == ' ' || *c == '\t') {
                    *p += 1;
                }
                out.push(' ');
                continue;
            }
            Some('\\') => {
                out.push('\\');
                out.extend(s.get(*p + 1));
                *p += 2;
                continue;
            }
            Some('{') => depth += 1,
            Some('}') => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            *p += 1;
            return Ok(out[1..].to_string());
        }
        out.push(s[*p]);
        *p += 1;
    }
}

/// What the backslash at `p` and what follows it stand for.
fn escape(s: &[char], p: &mut usize) -> String {
    *p += 2;
    let digits = |p: &mut usize, radix: u32, most: usize| {
        let start = *p;
        while *p < s.len() && *p - start < most && s[*p].is_digit(radix) {
            *p += 1;
        }
        let text: String = s[start..*p].iter().collect();
        u32::from_str_radix(&text, radix)
            .ok()
            .and_then(char::from_u32)
    };
    match s.get(*p - 1) {
        None => "\\".into(),
        Some('n') => "\n".into(),
        Some('t') => "\t".into(),
        Some('r') => "\r".into(),
        Some('a') => "\x07".into(),
        Some('b') => "\x08".into(),
        Some('f') => "\x0c".into(),
        Some('v') => "\x0b".into(),
        Some('\n') => {
            while s.get(*p).is_some_and(|c| *c == ' ' || *c == '\t') {
                *p += 1;
            }
            " ".into()
        }
        Some('x') => digits(p, 16, 2).map_or("x".into(), String::from),
        Some('u') => digits(p, 16, 4).map_or("u".into(), String::from),
        Some(c) if c.is_digit(8) => {
            *p -= 1;
            digits(p, 8, 3).map_or(String::new(), String::from)
        }
        Some(c) => c.to_string(),
    }
}

/// Whether `text` matches the pattern: `*`, `?`, `[a-z]` and `\x`.
pub fn glob(pattern: &str, text: &str, nocase: bool) -> bool {
    fn at(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len()).any(|i| at(&p[1..], &t[i..])),
            Some('?') => !t.is_empty() && at(&p[1..], &t[1..]),
            Some('[') => {
                let Some(end) = p.iter().position(|c| *c == ']') else {
                    return false;
                };
                let Some(c) = t.first() else { return false };
                let (set, mut i, mut found) = (&p[1..end], 0, false);
                while i < set.len() {
                    if set.get(i + 1) == Some(&'-') && i + 2 < set.len() {
                        found |= set[i] <= *c && *c <= set[i + 2];
                        i += 3;
                    } else {
                        found |= set[i] == *c;
                        i += 1;
                    }
                }
                found && at(&p[end + 1..], &t[1..])
            }
            Some('\\') if p.len() > 1 => t.first() == Some(&p[1]) && at(&p[2..], &t[1..]),
            Some(c) => t.first() == Some(c) && at(&p[1..], &t[1..]),
        }
    }
    let chars = |s: &str| -> Vec<char> {
        match nocase {
            true => s.to_lowercase().chars().collect(),
            false => s.chars().collect(),
        }
    };
    at(&chars(pattern), &chars(text))
}

/// A number of `expr`, or a text that is not one.
#[derive(Clone, Debug)]
enum Num {
    I(i64),
    F(f64),
    S(String),
}

fn num(text: &str) -> Num {
    let t = text.trim();
    let (negative, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let based = [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ]
    .iter()
    .find_map(|(prefix, radix)| i64::from_str_radix(digits.strip_prefix(prefix)?, *radix).ok());
    // `010` is 8, as in Tcl 8.
    let octal = (digits.len() > 1 && digits.starts_with('0'))
        .then(|| i64::from_str_radix(digits, 8).ok())
        .flatten();
    if let Some(v) = based.or(octal).or_else(|| digits.parse::<i64>().ok()) {
        return Num::I(if negative { v.wrapping_neg() } else { v });
    }
    let float = !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c));
    match t.parse::<f64>() {
        Ok(v) if float => Num::F(v),
        _ => Num::S(text.to_string()),
    }
}

fn show(n: &Num) -> String {
    match n {
        Num::I(v) => v.to_string(),
        Num::F(v) if v.is_finite() && v.abs() < 1e17 && (v.abs() >= 1e-4 || *v == 0.0) => {
            format!("{v:?}")
        }
        Num::F(v) if v.is_finite() => {
            let text = format!("{v:e}");
            let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
            let sign = if exponent.starts_with('-') { '-' } else { '+' };
            format!("{mantissa}e{sign}{}", exponent.trim_start_matches('-'))
        }
        Num::F(v) if v.is_nan() => "NaN".into(),
        Num::F(v) => if *v > 0.0 { "Inf" } else { "-Inf" }.into(),
        Num::S(s) => s.clone(),
    }
}

fn truthy(n: &Num) -> Result<bool, Flow> {
    match n {
        Num::I(v) => Ok(*v != 0),
        Num::F(v) => Ok(*v != 0.0),
        Num::S(s) => match s.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" | "t" | "y" => Ok(true),
            "false" | "no" | "off" | "f" | "n" => Ok(false),
            _ => error(format!("expected boolean value but got \"{s}\"")),
        },
    }
}

fn float(n: &Num) -> Option<f64> {
    match n {
        Num::I(v) => Some(*v as f64),
        Num::F(v) => Some(*v),
        Num::S(_) => None,
    }
}

/// The binary operators of `expr`, the longest first where one starts another.
const OPERATORS: [(&str, u8); 23] = [
    ("**", 11),
    ("*", 10),
    ("/", 10),
    ("%", 10),
    ("+", 9),
    ("-", 9),
    ("<<", 8),
    (">>", 8),
    ("<=", 7),
    (">=", 7),
    ("<", 7),
    (">", 7),
    ("==", 6),
    ("!=", 6),
    ("eq", 6),
    ("ne", 6),
    ("in", 6),
    ("ni", 6),
    ("&&", 2),
    ("||", 1),
    ("&", 5),
    ("^", 4),
    ("|", 3),
];

fn binary(op: &str, a: &Num, b: &Num) -> Result<Num, Flow> {
    let flag = |v: bool| Ok(Num::I(v as i64));
    match op {
        "eq" => return flag(show(a) == show(b)),
        "ne" => return flag(show(a) != show(b)),
        "in" => return flag(list(&show(b))?.contains(&show(a))),
        "ni" => return flag(!list(&show(b))?.contains(&show(a))),
        _ => {}
    }
    if let "==" | "!=" | "<" | ">" | "<=" | ">=" = op {
        let order = match (a, b) {
            (Num::I(x), Num::I(y)) => x.cmp(y),
            _ => match (float(a), float(b)) {
                (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                _ => show(a).cmp(&show(b)),
            },
        };
        return flag(match op {
            "==" => order.is_eq(),
            "!=" => order.is_ne(),
            "<" => order.is_lt(),
            ">" => order.is_gt(),
            "<=" => order.is_le(),
            _ => order.is_ge(),
        });
    }
    match (a, b) {
        (Num::S(_), _) | (_, Num::S(_)) => error(format!(
            "can't use non-numeric string as operand of \"{op}\""
        )),
        (Num::I(x), Num::I(y)) => {
            let (x, y) = (*x, *y);
            Ok(Num::I(match op {
                "+" => x.wrapping_add(y),
                "-" => x.wrapping_sub(y),
                "*" => x.wrapping_mul(y),
                "/" | "%" if y == 0 => return error("divide by zero"),
                // Towards minus infinity, and a remainder with the sign of the divisor.
                "/" => x.wrapping_div_euclid(y) - (y < 0 && x.wrapping_rem_euclid(y) != 0) as i64,
                "%" => x.wrapping_sub(y.wrapping_mul(
                    x.wrapping_div_euclid(y) - (y < 0 && x.wrapping_rem_euclid(y) != 0) as i64,
                )),
                "**" if y < 0 => return Ok(Num::F((x as f64).powf(y as f64))),
                "**" => x.wrapping_pow(y.min(u32::MAX as i64) as u32),
                "<<" => x.wrapping_shl(y as u32),
                ">>" => x.wrapping_shr(y as u32),
                "&" => x & y,
                "|" => x | y,
                _ => x ^ y,
            }))
        }
        _ => {
            let (x, y) = (float(a).unwrap_or(0.0), float(b).unwrap_or(0.0));
            Ok(Num::F(match op {
                "+" => x + y,
                "-" => x - y,
                "*" => x * y,
                "/" if y == 0.0 => return error("divide by zero"),
                "/" => x / y,
                "**" => x.powf(y),
                _ => {
                    return error(format!(
                        "can't use floating-point value as operand of \"{op}\""
                    ));
                }
            }))
        }
    }
}

fn function(name: &str, args: &[Num]) -> Result<Num, Flow> {
    let floats: Option<Vec<f64>> = args.iter().map(float).collect();
    let Some(f) = floats else {
        return error(format!(
            "argument to math function \"{name}\" is not a number"
        ));
    };
    let one = |g: fn(f64) -> f64| match f.as_slice() {
        [x] => Ok(Num::F(g(*x))),
        _ => error(format!("wrong # args for math function \"{name}\"")),
    };
    match (name, args) {
        ("abs", [Num::I(x)]) => Ok(Num::I(x.wrapping_abs())),
        ("abs", _) => one(f64::abs),
        ("int" | "wide" | "entier", [_]) => Ok(Num::I(f[0] as i64)),
        ("round", [_]) => Ok(Num::I(f[0].round() as i64)),
        ("bool", [x]) => Ok(Num::I(truthy(x)? as i64)),
        ("double", _) => one(|x| x),
        ("floor", _) => one(f64::floor),
        ("ceil", _) => one(f64::ceil),
        ("sqrt", _) => one(f64::sqrt),
        ("exp", _) => one(f64::exp),
        ("log", _) => one(f64::ln),
        ("log10", _) => one(f64::log10),
        ("sin", _) => one(f64::sin),
        ("cos", _) => one(f64::cos),
        ("tan", _) => one(f64::tan),
        ("atan", _) => one(f64::atan),
        ("pow", [_, _]) => Ok(Num::F(f[0].powf(f[1]))),
        ("fmod", [_, _]) => Ok(Num::F(f[0] % f[1])),
        ("min" | "max", [first, ..]) => {
            let mut best = first.clone();
            for n in args {
                let less = float(n) < float(&best);
                if less == (name == "min") && float(n) != float(&best) {
                    best = n.clone();
                }
            }
            Ok(best)
        }
        _ => error(format!("unknown math function \"{name}\", or wrong # args")),
    }
}

/// `format`: the conversions of C.
/// The value at a path of keys in a dictionary, which is a list of keys and values.
fn dict_get(dict: &str, keys: &[String]) -> Result<Option<String>, Flow> {
    let mut value = dict.to_string();
    for key in keys {
        let pairs = list(&value)?;
        if pairs.len() % 2 == 1 {
            return error("missing value to go with key");
        }
        // The last of two equal keys wins, as when a dictionary is built from a list.
        match pairs.chunks(2).rev().find(|p| p[0] == *key) {
            Some(pair) => value = pair[1].clone(),
            None => return Ok(None),
        }
    }
    Ok(Some(value))
}

/// What becomes of a value of a dictionary, `None` when it is not there or is removed.
type Change<'a> = &'a mut dyn FnMut(Option<&str>) -> Result<Option<String>, Flow>;

/// A dictionary with the value at a path of keys changed by `change`: `None` removes it.
fn dict_put(dict: &str, keys: &[String], change: Change) -> Result<String, Flow> {
    let mut pairs = list(dict)?;
    if pairs.len() % 2 == 1 {
        return error("missing value to go with key");
    }
    let at = (0..pairs.len()).step_by(2).find(|i| pairs[*i] == keys[0]);
    let old = at.map(|i| pairs[i + 1].as_str());
    let new = match keys.len() {
        1 => change(old)?,
        _ => Some(dict_put(old.unwrap_or(""), &keys[1..], change)?),
    };
    match (at, new) {
        (Some(i), Some(new)) => pairs[i + 1] = new,
        (None, Some(new)) => pairs.extend([keys[0].clone(), new]),
        (Some(i), None) => drop(pairs.drain(i..i + 2)),
        (None, None) => {}
    }
    Ok(join(&pairs))
}

/// The dictionaries merged into one, each key once: a later value replaces an earlier one.
fn dict_merge(dicts: &[String]) -> Result<String, Flow> {
    let mut dict = String::new();
    for more in dicts {
        let pairs = list(more)?;
        if pairs.len() % 2 == 1 {
            return error("missing value to go with key");
        }
        for pair in pairs.chunks(2) {
            dict = dict_put(&dict, &pair[..1], &mut |_| Ok(Some(pair[1].clone())))?;
        }
    }
    Ok(dict)
}

/// `scan`: the fields of `text` that the conversions of `spec` read, `None` for one that
/// `%*` skips or that the text ended before.
fn scan(text: &str, spec: &str) -> Result<Vec<Option<String>>, Flow> {
    let text: Vec<char> = text.chars().collect();
    let (mut at, mut out) = (0, vec![]);
    let mut spec = spec.chars().peekable();
    let mut stopped = false;
    while let Some(c) = spec.next() {
        if c.is_whitespace() {
            while at < text.len() && text[at].is_whitespace() {
                at += 1;
            }
            continue;
        }
        if c != '%' || spec.peek() == Some(&'%') {
            if c == '%' {
                spec.next();
            }
            if !stopped && text.get(at) == Some(&c) {
                at += 1;
            } else {
                stopped = true;
            }
            continue;
        }
        let skip = spec.next_if_eq(&'*').is_some();
        let mut width = String::new();
        while let Some(d) = spec.next_if(|d| d.is_ascii_digit()) {
            width.push(d);
        }
        let width = width.parse::<usize>().unwrap_or(usize::MAX);
        while spec.next_if(|m| matches!(m, 'l' | 'h' | 'L')).is_some() {}
        let Some(kind) = spec.next() else {
            return error("bad scan conversion character");
        };
        if kind != 'c' {
            while at < text.len() && text[at].is_whitespace() {
                at += 1;
            }
        }
        let start = at;
        let mut take = |ok: &dyn Fn(usize, char) -> bool| {
            while at < text.len() && at - start < width && ok(at - start, text[at]) {
                at += 1;
            }
            text[start..at].iter().collect::<String>()
        };
        let sign = |i: usize, c: char| i == 0 && matches!(c, '+' | '-');
        let field = match kind {
            _ if stopped => None,
            'd' | 'i' | 'u' => {
                let t = take(&|i, c| c.is_ascii_digit() || sign(i, c));
                t.parse::<i64>().ok().map(|v| v.to_string())
            }
            'x' | 'X' | 'o' | 'b' => {
                let radix = match kind {
                    'o' => 8,
                    'b' => 2,
                    _ => 16,
                };
                let t = take(&|_, c| c.is_digit(radix));
                i64::from_str_radix(&t, radix).ok().map(|v| v.to_string())
            }
            'f' | 'e' | 'g' | 'E' | 'G' => {
                let t = take(&|i, c| {
                    c.is_ascii_digit()
                        || matches!(c, '.' | 'e' | 'E')
                        || sign(i, c)
                        || i > 0
                            && matches!(c, '+' | '-')
                            && matches!(text[start + i - 1], 'e' | 'E')
                });
                t.parse::<f64>().ok().map(|v| format!("{v:?}"))
            }
            's' => Some(take(&|_, c| !c.is_whitespace())).filter(|t| !t.is_empty()),
            'c' => text.get(at).map(|c| {
                at += 1;
                (*c as u32).to_string()
            }),
            other => return error(format!("bad scan conversion character \"{other}\"")),
        };
        stopped |= field.is_none();
        if !skip {
            out.push(field);
        }
    }
    Ok(out)
}

fn format(spec: &str, args: &[String]) -> Result<String, Flow> {
    let (mut out, mut args) = (String::new(), args.iter());
    let mut chars = spec.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let (mut flags, mut width, mut precision) = (String::new(), String::new(), None);
        while let Some(f) = chars.next_if(|c| "-+ 0#".contains(*c)) {
            flags.push(f);
        }
        while let Some(d) = chars.next_if(|c| c.is_ascii_digit()) {
            width.push(d);
        }
        if chars.next_if_eq(&'.').is_some() {
            let mut digits = String::new();
            while let Some(d) = chars.next_if(|c| c.is_ascii_digit()) {
                digits.push(d);
            }
            precision = Some(digits.parse::<usize>().unwrap_or(0));
        }
        while chars.next_if(|c| "hlL".contains(*c)).is_some() {}
        let Some(kind) = chars.next() else {
            return error("format string ended in middle of field specifier");
        };
        if kind == '%' {
            out.push('%');
            continue;
        }
        let Some(arg) = args.next() else {
            return error("not enough arguments for all format specifiers");
        };
        let integer = || match num(arg) {
            Num::I(v) => Ok(v),
            Num::F(v) => Ok(v as i64),
            Num::S(s) => error(format!("expected integer but got \"{s}\"")),
        };
        let real = || match float(&num(arg)) {
            Some(v) => Ok(v),
            None => error(format!("expected floating-point number but got \"{arg}\"")),
        };
        let exponent = |v: f64, digits: usize| {
            let text = format!("{v:.digits$e}");
            let (mantissa, e) = text.split_once('e').unwrap_or((&text, "0"));
            let sign = if e.starts_with('-') { '-' } else { '+' };
            format!("{mantissa}e{sign}{:0>2}", e.trim_start_matches('-'))
        };
        let (mut body, mut numeric) = (String::new(), true);
        match kind {
            'd' | 'i' | 'u' => body = integer()?.to_string(),
            'x' => body = format!("{:x}", integer()?),
            'X' => body = format!("{:X}", integer()?),
            'o' => body = format!("{:o}", integer()?),
            'b' => body = format!("{:b}", integer()?),
            'c' => {
                numeric = false;
                body.extend(char::from_u32(integer()? as u32));
            }
            's' => {
                numeric = false;
                body = match precision {
                    Some(most) => arg.chars().take(most).collect(),
                    None => arg.clone(),
                };
            }
            'f' => body = format!("{:.*}", precision.unwrap_or(6), real()?),
            'e' => body = exponent(real()?, precision.unwrap_or(6)),
            'E' => body = exponent(real()?, precision.unwrap_or(6)).to_uppercase(),
            'g' | 'G' => {
                let (v, digits) = (real()?, precision.unwrap_or(6).max(1));
                let e = if v == 0.0 {
                    0
                } else {
                    v.abs().log10().floor() as i32
                };
                body = if e < -4 || e >= digits as i32 {
                    let text = exponent(v, digits - 1);
                    let (mantissa, e) = text.split_once('e').unwrap_or((&text, ""));
                    let mantissa = match mantissa.contains('.') {
                        true => mantissa.trim_end_matches('0').trim_end_matches('.'),
                        false => mantissa,
                    };
                    format!("{mantissa}e{e}")
                } else {
                    let text = format!("{:.*}", (digits as i32 - 1 - e).max(0) as usize, v);
                    match text.contains('.') {
                        true => text.trim_end_matches('0').trim_end_matches('.').to_string(),
                        false => text,
                    }
                };
            }
            other => return error(format!("bad field specifier \"{other}\"")),
        }
        if kind == 'G' {
            body = body.to_uppercase();
        }
        if numeric && !body.starts_with('-') {
            if flags.contains('+') {
                body.insert(0, '+');
            } else if flags.contains(' ') {
                body.insert(0, ' ');
            }
        }
        if flags.contains('#') && matches!(kind, 'x' | 'X' | 'o' | 'b') {
            body.insert_str(0, &format!("0{kind}"));
        }
        let pad = width
            .parse::<usize>()
            .unwrap_or(0)
            .saturating_sub(body.chars().count());
        if flags.contains('-') {
            out.push_str(&body);
            out.push_str(&" ".repeat(pad));
        } else if flags.contains('0') && numeric {
            let digits = body.trim_start_matches(['-', '+', ' ']).to_string();
            out.push_str(&body[..body.len() - digits.len()]);
            out.push_str(&"0".repeat(pad));
            out.push_str(&digits);
        } else {
            out.push_str(&" ".repeat(pad));
            out.push_str(&body);
        }
    }
    Ok(out)
}

/// An index of a list or of a string: `3`, `end`, `end-1`.
fn index(text: &str, len: usize) -> Result<i64, Flow> {
    let t = text.trim();
    let bad = || {
        error(format!(
            "bad index \"{text}\": must be integer?[+-]integer? or end?[+-]integer?"
        ))
    };
    if let Some(rest) = t.strip_prefix("end") {
        return match (rest.is_empty(), rest.parse::<i64>()) {
            (true, _) => Ok(len as i64 - 1),
            (false, Ok(offset)) => Ok(len as i64 - 1 + offset),
            _ => bad(),
        };
    }
    match num(t) {
        Num::I(v) => Ok(v),
        _ => bad(),
    }
}

impl Interp {
    /// An open file by its channel name.
    // shortcut: a file both read and written (`r+`) is written where the read buffer ends, not
    // where `gets` stopped; add `seek` and a real position when a script needs it.
    fn file(&mut self, name: &str) -> Result<&mut (std::io::BufReader<std::fs::File>, bool), Flow> {
        self.files
            .get_mut(name)
            .ok_or_else(|| Flow::Error(format!("can not find channel named \"{name}\"")))
    }

    /// The level and the name there of a variable of the current level.
    fn resolve(&self, name: &str) -> (usize, String) {
        let (base, element) = match name.find('(') {
            Some(at) if name.ends_with(')') => name.split_at(at),
            _ => (name, ""),
        };
        let (mut level, mut base) = (self.level, base.trim_start_matches("::").to_string());
        if name.starts_with("::") {
            level = 0;
        }
        while let Some(Slot::Link(to, other)) = self.frames[level].0.get(&base) {
            (level, base) = (*to, other.clone());
        }
        (level, base + element)
    }

    pub fn get(&self, name: &str) -> Option<String> {
        let (level, name) = self.resolve(name);
        match self.frames[level].0.get(&name) {
            Some(Slot::Value(v)) => Some(v.clone()),
            // The environment of the process is the array `env`.
            _ if level == 0 => std::env::var(name.strip_prefix("env(")?.strip_suffix(')')?).ok(),
            _ => None,
        }
    }

    pub fn set(&mut self, name: &str, value: &str) {
        let (level, name) = self.resolve(name);
        self.frames[level]
            .0
            .insert(name, Slot::Value(value.to_string()));
    }

    fn read(&self, name: &str) -> Res {
        match self.get(name) {
            Some(v) => Ok(v),
            None => error(format!("can't read \"{name}\": no such variable")),
        }
    }

    /// The elements of an array: their names and values.
    fn elements(&self, array: &str) -> Vec<(String, String)> {
        let (level, base) = self.resolve(array);
        let prefix = format!("{base}(");
        let mut found: Vec<(String, String)> = (self.frames[level].0.iter())
            .filter_map(|(name, slot)| match slot {
                Slot::Value(v) => Some((
                    name.strip_prefix(&prefix)?.strip_suffix(')')?.to_string(),
                    v.clone(),
                )),
                Slot::Link(..) => None,
            })
            .collect();
        found.sort();
        found
    }

    /// Runs a script: its last value.
    pub fn eval(&mut self, host: &mut dyn Host, script: &str) -> Res {
        let s: Vec<char> = script.chars().collect();
        self.run(host, &s, &mut 0, false, false)
    }

    /// Runs a script given by the user, command by command: a `return` ends it, and the
    /// host decides whether a command that fails ends it.
    pub fn eval_top(&mut self, host: &mut dyn Host, script: &str) -> Res {
        let s: Vec<char> = script.chars().collect();
        match self.run(host, &s, &mut 0, false, true) {
            Err(Flow::Return(v)) => Ok(v),
            Err(Flow::Break | Flow::Continue) => error("invoked \"break\" outside of a loop"),
            other => other,
        }
    }

    fn run(
        &mut self,
        host: &mut dyn Host,
        s: &[char],
        p: &mut usize,
        bracket: bool,
        top: bool,
    ) -> Res {
        let mut result = String::new();
        loop {
            while *p < s.len() && (s[*p].is_whitespace() || s[*p] == ';') {
                *p += 1;
            }
            match s.get(*p) {
                None if bracket => return error("missing close-bracket"),
                None => return Ok(result),
                Some(']') if bracket => {
                    *p += 1;
                    return Ok(result);
                }
                Some('#') => {
                    while *p < s.len() && s[*p] != '\n' {
                        *p += 1 + (s[*p] == '\\') as usize;
                    }
                    continue;
                }
                _ => {}
            }
            let start = *p;
            let echo = self.echo;
            let done = match self.words(host, s, p, bracket) {
                Ok(words) if words.is_empty() || self.skip > 0 => continue,
                Ok(words) => self.call(host, &words),
                Err(e) => Err(e),
            };
            match done {
                Ok(v) => {
                    // `quietly` has turned it off for this command.
                    let show = std::mem::replace(&mut self.echo, echo);
                    if top && show && !v.is_empty() {
                        host.put(&format!("{v}\n"));
                    }
                    result = v;
                }
                Err(Flow::Error(message)) if top && host.failed(&message) => {
                    // The rest of the command is read, not run.
                    *p = start;
                    self.skip += 1;
                    let read = self.words(host, s, p, bracket);
                    self.skip -= 1;
                    read?;
                    result.clear();
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// The words of the command at `p`, with their substitutions done.
    fn words(
        &mut self,
        host: &mut dyn Host,
        s: &[char],
        p: &mut usize,
        bracket: bool,
    ) -> Result<Vec<String>, Flow> {
        let mut out = vec![];
        loop {
            loop {
                match (s.get(*p), s.get(*p + 1)) {
                    (Some(' ' | '\t' | '\r'), _) => *p += 1,
                    (Some('\\'), Some('\n')) => *p += 2,
                    _ => break,
                }
            }
            match s.get(*p) {
                None => return Ok(out),
                Some('\n' | ';') => {
                    *p += 1;
                    return Ok(out);
                }
                Some(']') if bracket => return Ok(out),
                _ => {}
            }
            // `{*}list`: each element is a word.
            let expand = s[*p..].starts_with(&['{', '*', '}'])
                && s.get(*p + 3).is_some_and(|c| !c.is_whitespace());
            *p += 3 * expand as usize;
            let word = match s[*p] {
                '{' => {
                    let word = braced(s, p)?;
                    if s.get(*p)
                        .is_some_and(|c| !c.is_whitespace() && !";]".contains(*c))
                    {
                        return error("extra characters after close-brace");
                    }
                    word
                }
                '"' => {
                    *p += 1;
                    let word = self.subst(host, s, p, Some('"'), false)?;
                    if s.get(*p) != Some(&'"') {
                        return error("missing \"");
                    }
                    *p += 1;
                    word
                }
                _ => self.subst(host, s, p, None, bracket)?,
            };
            match expand {
                true => out.extend(list(&word)?),
                false => out.push(word),
            }
        }
    }

    /// Text with its variables, commands and backslashes replaced, up to `until`, or up
    /// to the end of a word without quotes.
    fn subst(
        &mut self,
        host: &mut dyn Host,
        s: &[char],
        p: &mut usize,
        until: Option<char>,
        bracket: bool,
    ) -> Res {
        let mut out = String::new();
        while let Some(&c) = s.get(*p) {
            let ends = match until {
                Some(stop) => c == stop,
                None => c.is_whitespace() || c == ';' || bracket && c == ']',
            };
            if ends {
                break;
            }
            match c {
                '\\' => out.push_str(&escape(s, p)),
                '[' => {
                    *p += 1;
                    out.push_str(&self.run(host, s, p, true, false)?);
                }
                '$' => match self.variable(host, s, p)? {
                    Some(value) => out.push_str(&value),
                    None => out.push('$'),
                },
                _ => {
                    out.push(c);
                    *p += 1;
                }
            }
        }
        Ok(out)
    }

    /// The value of the variable named after the `$` at `p`, if a name follows it.
    fn variable(
        &mut self,
        host: &mut dyn Host,
        s: &[char],
        p: &mut usize,
    ) -> Result<Option<String>, Flow> {
        *p += 1;
        let mut name = String::new();
        if s.get(*p) == Some(&'{') {
            let Some(len) = s[*p..].iter().position(|c| *c == '}') else {
                return error("missing close-brace for variable name");
            };
            name.extend(&s[*p + 1..*p + len]);
            *p += len + 1;
        } else {
            while let Some(&c) = s.get(*p) {
                let colons = c == ':' && s.get(*p + 1) == Some(&':');
                if !(c.is_alphanumeric() || c == '_' || colons) {
                    break;
                }
                name.extend(&s[*p..*p + 1 + colons as usize]);
                *p += 1 + colons as usize;
            }
            if name.is_empty() {
                return Ok(None);
            }
            if s.get(*p) == Some(&'(') {
                *p += 1;
                let element = self.subst(host, s, p, Some(')'), false)?;
                *p += 1;
                name = format!("{name}({element})");
            }
        }
        match self.skip {
            0 => self.read(&name).map(Some),
            _ => Ok(Some(String::new())),
        }
    }

    /// Runs one command.
    pub fn call(&mut self, host: &mut dyn Host, words: &[String]) -> Res {
        let (name, args) = (words[0].as_str(), &words[1..]);
        if self.depth > 300 {
            return error("too many nested evaluations (infinite loop?)");
        }
        self.depth += 1;
        let done = match self.procs.get(name).cloned() {
            Some((params, body)) => self.procedure(host, name, &params, &body, args),
            None => match host.command(self, name, args) {
                Some(done) => done,
                None => self.builtin(host, name, args),
            },
        };
        self.depth -= 1;
        done
    }

    fn procedure(
        &mut self,
        host: &mut dyn Host,
        name: &str,
        params: &[String],
        body: &str,
        args: &[String],
    ) -> Res {
        let mut frame = HashMap::new();
        let rest = params.last().is_some_and(|p| p == "args");
        let named = params.len() - rest as usize;
        let usage = || {
            let mut words = vec![name.to_string()];
            for (i, param) in params.iter().enumerate() {
                let spec = list(param).unwrap_or_default();
                words.push(match (rest && i == named, spec.as_slice()) {
                    (true, _) => "?arg ...?".to_string(),
                    (false, [name, _]) => format!("?{name}?"),
                    _ => param.clone(),
                });
            }
            usage(&words.join(" "))
        };
        for (i, param) in params[..named].iter().enumerate() {
            let spec = list(param)?;
            let value = match (args.get(i), spec.get(1)) {
                (Some(given), _) => given.clone(),
                (None, Some(default)) => default.clone(),
                (None, None) => return usage(),
            };
            frame.insert(
                spec.first().cloned().unwrap_or_default(),
                Slot::Value(value),
            );
        }
        if rest {
            let more = join(&args[named.min(args.len())..]);
            frame.insert("args".to_string(), Slot::Value(more));
        } else if args.len() > named {
            return usage();
        }
        self.frames.push((frame, self.level));
        let caller = std::mem::replace(&mut self.level, self.frames.len() - 1);
        let done = self.eval(host, body);
        self.frames.pop();
        self.level = caller;
        match done {
            Err(Flow::Return(v)) => Ok(v),
            Err(Flow::Break | Flow::Continue) => error("invoked \"break\" outside of a loop"),
            other => other,
        }
    }

    /// The level that `uplevel` and `upvar` name: `1` by default, `#0` for the global one.
    fn level_of(&self, text: &str) -> Option<usize> {
        if let Some(absolute) = text.strip_prefix('#') {
            return absolute.parse().ok().filter(|l| *l < self.frames.len());
        }
        let mut level = self.level;
        for _ in 0..text.parse::<usize>().ok()? {
            level = self.frames[level].1;
        }
        Some(level)
    }

    /// The value of an expression.
    pub fn expr(&mut self, host: &mut dyn Host, text: &str) -> Res {
        self.number(host, text).map(|n| show(&n))
    }

    fn number(&mut self, host: &mut dyn Host, text: &str) -> Result<Num, Flow> {
        let s: Vec<char> = text.chars().collect();
        let mut p = 0;
        let value = self.ternary(host, &s, &mut p)?;
        while s.get(p).is_some_and(|c| c.is_whitespace()) {
            p += 1;
        }
        match p < s.len() {
            true => error(format!("syntax error in expression \"{text}\"")),
            false => Ok(value),
        }
    }

    fn condition(&mut self, host: &mut dyn Host, text: &str) -> Result<bool, Flow> {
        truthy(&self.number(host, text)?)
    }

    fn ternary(&mut self, host: &mut dyn Host, s: &[char], p: &mut usize) -> Result<Num, Flow> {
        let test = self.operation(host, s, p, 0)?;
        let space = |p: &mut usize| {
            while s.get(*p).is_some_and(|c| c.is_whitespace()) {
                *p += 1;
            }
        };
        space(p);
        if s.get(*p) != Some(&'?') {
            return Ok(test);
        }
        *p += 1;
        let yes = self.skip > 0 || truthy(&test)?;
        self.skip += !yes as u32;
        let first = self.ternary(host, s, p);
        self.skip -= !yes as u32;
        space(p);
        if s.get(*p) != Some(&':') {
            return error("missing `:` in a `?:` expression");
        }
        *p += 1;
        self.skip += yes as u32;
        let second = self.ternary(host, s, p);
        self.skip -= yes as u32;
        let (first, second) = (first?, second?);
        Ok(if yes { first } else { second })
    }

    /// Operands and the operators between them that bind at least as tightly as `least`.
    fn operation(
        &mut self,
        host: &mut dyn Host,
        s: &[char],
        p: &mut usize,
        least: u8,
    ) -> Result<Num, Flow> {
        let mut left = self.operand(host, s, p)?;
        loop {
            while s.get(*p).is_some_and(|c| c.is_whitespace()) {
                *p += 1;
            }
            let found = OPERATORS.iter().find(|(op, _)| {
                let word = op.chars().all(char::is_alphabetic);
                let after = s.get(*p + op.len());
                s[*p..].starts_with(&op.chars().collect::<Vec<_>>())
                    && !(word && after.is_some_and(|c| c.is_alphanumeric() || *c == '_'))
            });
            let Some(&(op, level)) = found.filter(|(_, level)| *level >= least.max(1)) else {
                return Ok(left);
            };
            *p += op.len();
            // `&&` and `||` do not run their right side when the left one decides.
            let decided = self.skip == 0
                && match op {
                    "&&" => !truthy(&left)?,
                    "||" => truthy(&left)?,
                    _ => false,
                };
            self.skip += decided as u32;
            let right = self.operation(host, s, p, level + (op != "**") as u8);
            self.skip -= decided as u32;
            let right = right?;
            left = match (self.skip > 0 || decided, op) {
                (true, "&&" | "||") if decided => Num::I((op == "||") as i64),
                (true, _) => Num::I(0),
                (false, "&&") => Num::I((truthy(&left)? && truthy(&right)?) as i64),
                (false, "||") => Num::I((truthy(&left)? || truthy(&right)?) as i64),
                (false, _) => binary(op, &left, &right)?,
            };
        }
    }

    fn operand(&mut self, host: &mut dyn Host, s: &[char], p: &mut usize) -> Result<Num, Flow> {
        while s.get(*p).is_some_and(|c| c.is_whitespace()) {
            *p += 1;
        }
        let Some(&c) = s.get(*p) else {
            return error("missing operand in expression");
        };
        match c {
            '(' => {
                *p += 1;
                let value = self.ternary(host, s, p)?;
                while s.get(*p).is_some_and(|c| c.is_whitespace()) {
                    *p += 1;
                }
                if s.get(*p) != Some(&')') {
                    return error("unbalanced open paren in expression");
                }
                *p += 1;
                Ok(value)
            }
            '-' | '+' | '!' | '~' => {
                *p += 1;
                let value = self.operand(host, s, p)?;
                if self.skip > 0 {
                    return Ok(Num::I(0));
                }
                match (c, value) {
                    ('!', value) => Ok(Num::I(!truthy(&value)? as i64)),
                    ('-', Num::I(v)) => Ok(Num::I(v.wrapping_neg())),
                    ('-', Num::F(v)) => Ok(Num::F(-v)),
                    ('~', Num::I(v)) => Ok(Num::I(!v)),
                    ('+', value @ (Num::I(_) | Num::F(_))) => Ok(value),
                    _ => error(format!(
                        "can't use non-numeric string as operand of \"{c}\""
                    )),
                }
            }
            '$' => match self.variable(host, s, p)? {
                Some(value) => Ok(num(&value)),
                None => error("invalid character \"$\" in expression"),
            },
            '[' => {
                *p += 1;
                Ok(num(&self.run(host, s, p, true, false)?))
            }
            '"' => {
                *p += 1;
                let text = self.subst(host, s, p, Some('"'), false)?;
                *p += 1;
                Ok(num(&text))
            }
            '{' => Ok(num(&braced(s, p)?)),
            c if c.is_ascii_digit() || c == '.' => {
                let start = *p;
                while let Some(&c) = s.get(*p) {
                    let hex = s[start..*p].iter().any(|c| "xX".contains(*c));
                    let sign = "+-".contains(c) && "eE".contains(s[*p - 1]) && !hex;
                    if !(c.is_alphanumeric() || c == '.' || sign) {
                        break;
                    }
                    *p += 1;
                }
                let text: String = s[start..*p].iter().collect();
                match num(&text) {
                    Num::S(_) => error(format!("invalid number \"{text}\" in expression")),
                    value => Ok(value),
                }
            }
            c if c.is_alphabetic() => {
                let start = *p;
                while s.get(*p).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                    *p += 1;
                }
                let name: String = s[start..*p].iter().collect();
                if s.get(*p) != Some(&'(') {
                    return match truthy(&Num::S(name.clone())) {
                        Ok(v) => Ok(Num::I(v as i64)),
                        Err(_) => error(format!("invalid bareword \"{name}\" in expression")),
                    };
                }
                *p += 1;
                let mut args = vec![];
                loop {
                    while s.get(*p).is_some_and(|c| c.is_whitespace()) {
                        *p += 1;
                    }
                    match s.get(*p) {
                        Some(')') => break,
                        Some(',') => *p += 1,
                        None => return error("missing close paren in a function call"),
                        _ => args.push(self.ternary(host, s, p)?),
                    }
                }
                *p += 1;
                match self.skip {
                    0 => function(&name, &args),
                    _ => Ok(Num::I(0)),
                }
            }
            other => error(format!("invalid character \"{other}\" in expression")),
        }
    }

    /// A loop body: whether the loop goes on.
    fn body(&mut self, host: &mut dyn Host, body: &str) -> Result<bool, Flow> {
        match self.eval(host, body) {
            Ok(_) | Err(Flow::Continue) => Ok(true),
            Err(Flow::Break) => Ok(false),
            Err(other) => Err(other),
        }
    }

    fn builtin(&mut self, host: &mut dyn Host, name: &str, args: &[String]) -> Res {
        let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
        let integer = |text: &str| match num(text) {
            Num::I(v) => Ok(v),
            _ => error(format!("expected integer but got \"{text}\"")),
        };
        let none = Ok(String::new());
        match (name, args.len()) {
            ("set", 1) => self.read(arg(0)),
            ("set", 2) => {
                self.set(arg(0), arg(1));
                Ok(arg(1).to_string())
            }
            ("set", _) => usage("set varName ?newValue?"),
            ("unset", _) => {
                let quiet = arg(0) == "-nocomplain";
                for name in args.iter().filter(|a| !a.starts_with('-')) {
                    let (level, at) = self.resolve(name);
                    let (prefix, vars) = (format!("{at}("), &mut self.frames[level].0);
                    let before = vars.len();
                    vars.retain(|k, _| *k != at && !k.starts_with(&prefix));
                    if vars.len() == before && !quiet {
                        return error(format!("can't unset \"{name}\": no such variable"));
                    }
                }
                none
            }
            ("incr", 1 | 2) => {
                let by = if args.len() == 2 { integer(arg(1))? } else { 1 };
                let value = integer(&self.get(arg(0)).unwrap_or("0".into()))?.wrapping_add(by);
                self.set(arg(0), &value.to_string());
                Ok(value.to_string())
            }
            ("append", 1..) => {
                let value = self.get(arg(0)).unwrap_or_default() + &args[1..].concat();
                self.set(arg(0), &value);
                Ok(value)
            }
            ("lappend", 1..) => {
                let mut items = list(&self.get(arg(0)).unwrap_or_default())?;
                items.extend(args[1..].iter().cloned());
                self.set(arg(0), &join(&items));
                Ok(join(&items))
            }
            ("puts", 1..=3) => {
                let newline = arg(0) != "-nonewline";
                let text = args.last().cloned().unwrap_or_default();
                let text = if newline { text + "\n" } else { text };
                // `stdout` and `stderr` both go to the transcript.
                let channel = match args.len() - !newline as usize {
                    2 => arg(args.len() - 2),
                    _ => "stdout",
                };
                if matches!(channel, "stdout" | "stderr") {
                    host.put(&text);
                    return none;
                }
                use std::io::Write;
                let (file, _) = self.file(channel)?;
                match file.get_mut().write_all(text.as_bytes()) {
                    Ok(()) => none,
                    Err(e) => Err(Flow::Error(format!("puts: {e}"))),
                }
            }
            // `open <file> ?r|r+|w|w+|a|a+?`: a channel for `gets`, `read` and `puts`.
            ("open", 1..=2) => {
                let mut options = std::fs::OpenOptions::new();
                match if args.len() == 2 { arg(1) } else { "r" } {
                    "r" => options.read(true),
                    "r+" => options.read(true).write(true),
                    "w" => options.write(true).create(true).truncate(true),
                    "w+" => options.read(true).write(true).create(true).truncate(true),
                    "a" => options.append(true).create(true),
                    "a+" => options.read(true).append(true).create(true),
                    other => {
                        return Err(Flow::Error(format!("illegal access mode \"{other}\"")));
                    }
                };
                let file = options
                    .open(home(arg(0)))
                    .map_err(|e| Flow::Error(format!("couldn't open \"{}\": {e}", arg(0))))?;
                // As Tcl does, the lowest number that is free, after the three standard ones.
                let free = (3..).find(|n| !self.files.contains_key(&format!("file{n}")));
                let name = format!("file{}", free.unwrap());
                self.files
                    .insert(name.clone(), (std::io::BufReader::new(file), false));
                Ok(name)
            }
            ("close", 1) => match self.files.remove(arg(0)) {
                Some(_) => none,
                None => self.file(arg(0)).map(|_| String::new()),
            },
            ("flush", 1) => none,
            ("eof", 1) => Ok((self.file(arg(0))?.1 as u8).to_string()),
            // `gets <channel> ?variable?`: a line, or with a variable its length, -1 at the end.
            ("gets", 1..=2) => {
                use std::io::BufRead;
                let (file, eof) = self.file(arg(0))?;
                let mut line = String::new();
                let read = file
                    .read_line(&mut line)
                    .map_err(|e| Flow::Error(format!("gets: {e}")))?;
                *eof = !line.ends_with('\n');
                let line = line.trim_end_matches('\n').trim_end_matches('\r');
                if args.len() == 1 {
                    return Ok(line.to_string());
                }
                let count = if read == 0 {
                    -1
                } else {
                    line.chars().count() as i64
                };
                let line = line.to_string();
                self.set(arg(1), &line);
                Ok(count.to_string())
            }
            // `read ?-nonewline? <channel>`: the rest of the file.
            ("read", 1..=2) => {
                use std::io::Read;
                let (file, eof) = self.file(args.last().unwrap())?;
                let mut text = String::new();
                file.read_to_string(&mut text)
                    .map_err(|e| Flow::Error(format!("read: {e}")))?;
                *eof = true;
                if arg(0) == "-nonewline" && text.ends_with('\n') {
                    text.pop();
                }
                Ok(text)
            }
            ("expr", 1..) => self.expr(host, &args.join(" ")),
            ("if", _) => {
                let mut i = 0;
                loop {
                    let test = self.condition(host, arg(i))?;
                    i += 1 + (arg(i + 1) == "then") as usize;
                    if i >= args.len() {
                        return usage(
                            "if expr ?then? script ?elseif expr script ...? ?else script?",
                        );
                    }
                    if test {
                        return self.eval(host, arg(i));
                    }
                    match arg(i + 1) {
                        "elseif" => i += 2,
                        "else" => return self.eval(host, arg(i + 2)),
                        "" => return none,
                        other => return self.eval(host, other),
                    }
                }
            }
            ("while", 2) => {
                while self.condition(host, arg(0))? && self.body(host, arg(1))? {}
                none
            }
            ("for", 4) => {
                self.eval(host, arg(0))?;
                while self.condition(host, arg(1))? && self.body(host, arg(3))? {
                    self.eval(host, arg(2))?;
                }
                none
            }
            ("foreach", n) if n >= 3 && n % 2 == 1 => {
                let mut pairs = vec![];
                for pair in args[..n - 1].chunks(2) {
                    pairs.push((list(&pair[0])?, list(&pair[1])?));
                }
                let rounds = pairs
                    .iter()
                    .map(|(names, values)| values.len().div_ceil(names.len().max(1)))
                    .max()
                    .unwrap_or(0);
                for round in 0..rounds {
                    for (names, values) in &pairs {
                        for (i, name) in names.iter().enumerate() {
                            let value = values.get(round * names.len() + i);
                            self.set(name, value.map_or("", String::as_str));
                        }
                    }
                    if !self.body(host, arg(n - 1))? {
                        break;
                    }
                }
                none
            }
            ("break", 0) => Err(Flow::Break),
            ("continue", 0) => Err(Flow::Continue),
            ("return", _) => Err(Flow::Return(match args.len() % 2 {
                1 => args.last().cloned().unwrap_or_default(),
                _ => String::new(),
            })),
            ("error", 1..) => error(arg(0)),
            ("exit", _) => Err(Flow::Exit(integer(arg(0)).unwrap_or(0) as u8)),
            ("catch", 1..=3) => {
                let (code, value) = match self.eval(host, arg(0)) {
                    Ok(v) => (0, v),
                    Err(Flow::Error(message)) => (1, message),
                    Err(Flow::Return(v)) => (2, v),
                    Err(Flow::Break) => (3, String::new()),
                    Err(Flow::Continue) => (4, String::new()),
                    Err(exit) => return Err(exit),
                };
                if args.len() >= 2 {
                    self.set(arg(1), &value);
                }
                Ok(code.to_string())
            }
            ("eval", 1..) => self.eval(host, &args.join(" ")),
            ("subst", 1) => {
                let s: Vec<char> = arg(0).chars().collect();
                self.subst(host, &s, &mut 0, Some('\0'), false)
            }
            ("proc", 3) => {
                self.procs
                    .insert(arg(0).to_string(), (list(arg(1))?, arg(2).to_string()));
                none
            }
            ("rename", 2) => match self.procs.remove(arg(0)) {
                Some(body) if arg(1).is_empty() => {
                    drop(body);
                    none
                }
                Some(body) => {
                    self.procs.insert(arg(1).to_string(), body);
                    none
                }
                None => error(format!("can't rename \"{}\": not a procedure", arg(0))),
            },
            ("global", _) => {
                for name in args.iter().filter(|_| self.level > 0) {
                    let link = Slot::Link(0, name.clone());
                    self.frames[self.level].0.insert(name.clone(), link);
                }
                none
            }
            // `variable name value name value ... [name]`: each name is the global one, and
            // takes the value that follows it.
            ("variable", _) => {
                for pair in args.chunks(2) {
                    if self.level > 0 {
                        let link = Slot::Link(0, pair[0].clone());
                        self.frames[self.level].0.insert(pair[0].clone(), link);
                    }
                    if let [name, value] = pair {
                        self.set(name, value);
                    }
                }
                none
            }
            ("upvar", 2..) => {
                let leveled = args.len() % 2 == 1;
                let Some(level) = self.level_of(if leveled { arg(0) } else { "1" }) else {
                    return error(format!("bad level \"{}\"", arg(0)));
                };
                for pair in args[leveled as usize..].chunks(2) {
                    let (to, other) = {
                        let here = std::mem::replace(&mut self.level, level);
                        let target = self.resolve(&pair[0]);
                        self.level = here;
                        target
                    };
                    self.frames[self.level]
                        .0
                        .insert(pair[1].clone(), Slot::Link(to, other));
                }
                none
            }
            ("uplevel", 1..) => {
                let leveled = args.len() > 1 && self.level_of(arg(0)).is_some();
                let level = self.level_of(if leveled { arg(0) } else { "1" });
                let here = std::mem::replace(&mut self.level, level.unwrap_or(0));
                let done = self.eval(host, &args[leveled as usize..].join(" "));
                self.level = here;
                done
            }
            ("list", _) => Ok(join(args)),
            ("llength", 1) => Ok(list(arg(0))?.len().to_string()),
            ("lindex", 1) => Ok(arg(0).to_string()),
            ("lindex", 2..) => {
                let mut value = arg(0).to_string();
                for at in &args[1..] {
                    let items = list(&value)?;
                    let i = index(at, items.len())?;
                    value = (usize::try_from(i).ok())
                        .and_then(|i| items.get(i).cloned())
                        .unwrap_or_default();
                }
                Ok(value)
            }
            ("lrange", 3) => {
                let items = list(arg(0))?;
                let first = index(arg(1), items.len())?.max(0) as usize;
                let last = index(arg(2), items.len())?.min(items.len() as i64 - 1);
                match first as i64 <= last {
                    true => Ok(join(&items[first..=last as usize])),
                    false => none,
                }
            }
            ("linsert", 2..) => {
                let mut items = list(arg(0))?;
                let at = (index(arg(1), items.len() + 1)?.max(0) as usize).min(items.len());
                items.splice(at..at, args[2..].iter().cloned());
                Ok(join(&items))
            }
            ("lreplace", 3..) => {
                let mut items = list(arg(0))?;
                let first = (index(arg(1), items.len())?.max(0) as usize).min(items.len());
                let last = index(arg(2), items.len())?.min(items.len() as i64 - 1) + 1;
                let last = (last.max(first as i64)) as usize;
                items.splice(first..last, args[3..].iter().cloned());
                Ok(join(&items))
            }
            ("lrepeat", 1..) => {
                let times = integer(arg(0))?.max(0) as usize;
                let items: Vec<String> = std::iter::repeat_n(&args[1..], times)
                    .flatten()
                    .cloned()
                    .collect();
                Ok(join(&items))
            }
            ("lreverse", 1) => {
                let mut items = list(arg(0))?;
                items.reverse();
                Ok(join(&items))
            }
            ("lassign", 1..) => {
                let items = list(arg(0))?;
                for (i, name) in args[1..].iter().enumerate() {
                    self.set(name, items.get(i).map_or("", String::as_str));
                }
                Ok(join(items.get(args.len() - 1..).unwrap_or_default()))
            }
            ("lsearch", 2..) => {
                let (options, rest) = args.split_at(args.len() - 2);
                let exact = options.iter().any(|o| o == "-exact");
                let found: Vec<String> = (list(&rest[0])?.iter().enumerate())
                    .filter(|(_, item)| match exact {
                        true => **item == rest[1],
                        false => glob(&rest[1], item, false),
                    })
                    .map(|(i, item)| match options.iter().any(|o| o == "-inline") {
                        true => item.clone(),
                        false => i.to_string(),
                    })
                    .collect();
                match options.iter().any(|o| o == "-all") {
                    true => Ok(join(&found)),
                    false if options.iter().any(|o| o == "-inline") => {
                        Ok(found.first().cloned().unwrap_or_default())
                    }
                    false => Ok(found.first().cloned().unwrap_or("-1".into())),
                }
            }
            ("lsort", 1..) => {
                let (options, rest) = args.split_at(args.len() - 1);
                let has = |option: &str| options.iter().any(|o| o == option);
                let mut items = list(&rest[0])?;
                if has("-integer") || has("-real") {
                    for item in &items {
                        if float(&num(item)).is_none() {
                            return error(format!("expected number but got \"{item}\""));
                        }
                    }
                    items.sort_by(|a, b| {
                        let (a, b) = (float(&num(a)), float(&num(b)));
                        a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
                    });
                } else if has("-dictionary") || has("-nocase") {
                    items.sort_by_key(|item| item.to_lowercase());
                } else {
                    items.sort();
                }
                if has("-unique") {
                    items.dedup();
                }
                if has("-decreasing") {
                    items.reverse();
                }
                Ok(join(&items))
            }
            ("concat", _) => {
                let parts = args.iter().map(|a| a.trim()).filter(|a| !a.is_empty());
                Ok(parts.collect::<Vec<_>>().join(" "))
            }
            ("join", 1 | 2) => {
                let separator = if args.len() == 2 { arg(1) } else { " " };
                Ok(list(arg(0))?.join(separator))
            }
            ("split", 1 | 2) => {
                let separators = if args.len() == 2 { arg(1) } else { " \t\n\r" };
                let parts: Vec<String> = match separators.is_empty() {
                    true => arg(0).chars().map(String::from).collect(),
                    false => (arg(0).split(|c| separators.contains(c)))
                        .map(String::from)
                        .collect(),
                };
                Ok(join(if arg(0).is_empty() { &[] } else { &parts }))
            }
            ("format", 1..) => format(arg(0), &args[1..]),
            // `scan <text> <format> ?variable...?`: how many were read, or the values.
            ("scan", 2..) => {
                let fields = scan(arg(0), arg(1))?;
                if args.len() == 2 {
                    let values: Vec<String> =
                        fields.into_iter().map(Option::unwrap_or_default).collect();
                    return Ok(join(&values));
                }
                if fields.len() != args.len() - 2 {
                    return error("different numbers of variable names and field specifiers");
                }
                let mut count = 0;
                for (name, field) in args[2..].iter().zip(fields) {
                    if let Some(value) = field {
                        self.set(name, &value);
                        count += 1;
                    }
                }
                Ok(count.to_string())
            }
            ("dict", 1..) => {
                // The commands that change the dictionary in a variable.
                let update = |me: &mut Self, keys: &[String], change: Change| -> Res {
                    let new = dict_put(&me.get(arg(1)).unwrap_or_default(), keys, change)?;
                    me.set(arg(1), &new);
                    Ok(new)
                };
                match (arg(0), args.len() - 1) {
                    ("create", n) if n % 2 == 0 => dict_merge(&[join(&args[1..])]),
                    ("get", 1..) => match dict_get(arg(1), &args[2..])? {
                        Some(value) => Ok(value),
                        None => error(format!(
                            "key \"{}\" not known in dictionary",
                            args.last().unwrap()
                        )),
                    },
                    ("exists", 2..) => {
                        let found = dict_get(arg(1), &args[2..]);
                        Ok((matches!(found, Ok(Some(_))) as u8).to_string())
                    }
                    ("size", 1) => Ok((list(&dict_merge(&args[1..2])?)?.len() / 2).to_string()),
                    ("keys" | "values", 1 | 2) => {
                        let pairs = list(&dict_merge(&args[1..2])?)?;
                        let pick = (arg(0) == "values") as usize;
                        let kept: Vec<String> = (pairs.chunks(2))
                            .filter(|p| args.len() < 3 || glob(arg(2), &p[pick], false))
                            .map(|p| p[pick].clone())
                            .collect();
                        Ok(join(&kept))
                    }
                    ("merge", _) => dict_merge(&args[1..]),
                    ("remove", 1..) => {
                        let mut dict = arg(1).to_string();
                        for key in &args[2..] {
                            dict = dict_put(&dict, std::slice::from_ref(key), &mut |_| Ok(None))?;
                        }
                        Ok(dict)
                    }
                    ("replace", n) if n % 2 == 1 => {
                        let mut dict = arg(1).to_string();
                        for pair in args[2..].chunks(2) {
                            dict = dict_put(&dict, &pair[..1], &mut |_| Ok(Some(pair[1].clone())))?;
                        }
                        Ok(dict)
                    }
                    ("set", 3..) => {
                        let value = args.last().unwrap().clone();
                        update(self, &args[2..args.len() - 1], &mut |_| {
                            Ok(Some(value.clone()))
                        })
                    }
                    ("unset", 2..) => update(self, &args[2..], &mut |_| Ok(None)),
                    ("append", 2..) => update(self, &args[2..3], &mut |old| {
                        Ok(Some(old.unwrap_or("").to_string() + &args[3..].concat()))
                    }),
                    ("lappend", 2..) => update(self, &args[2..3], &mut |old| {
                        let mut items = list(old.unwrap_or(""))?;
                        items.extend(args[3..].iter().cloned());
                        Ok(Some(join(&items)))
                    }),
                    ("incr", 2 | 3) => update(self, &args[2..3], &mut |old| {
                        let by = if args.len() == 4 { integer(arg(3))? } else { 1 };
                        Ok(Some(
                            (integer(old.unwrap_or("0"))?.wrapping_add(by)).to_string(),
                        ))
                    }),
                    // `dict for {key value} <dictionary> <body>`
                    ("for", 3) => {
                        let names = list(arg(1))?;
                        if names.len() != 2 {
                            return error("must have exactly two variable names");
                        }
                        let dict = dict_merge(&args[2..3])?;
                        for pair in list(&dict)?.chunks(2) {
                            self.set(&names[0], &pair[0]);
                            self.set(&names[1], &pair[1]);
                            if !self.body(host, arg(3))? {
                                break;
                            }
                        }
                        none
                    }
                    _ => error(format!(
                        "dict: unknown or misused subcommand \"{}\": must be append, create, exists, for, get, incr, keys, lappend, merge, remove, replace, set, size, unset or values",
                        arg(0)
                    )),
                }
            }
            ("regexp" | "regsub", 2..) => {
                // shortcut: the syntax of the `regex` crates, close to Tcl's but not the same
                // (no `\y`, `\m`, `\M`, no back references).
                let options = args.iter().take_while(|a| a.starts_with('-') && *a != "--");
                let options: Vec<&str> = options.map(String::as_str).collect();
                let rest = &args[options.len() + (arg(options.len()) == "--") as usize..];
                let (all, inline) = (options.contains(&"-all"), options.contains(&"-inline"));
                let [pattern, text, more @ ..] = rest else {
                    return usage(&format!("{name} ?options? exp string ..."));
                };
                let syntax = regex_automata::util::syntax::Config::new()
                    .case_insensitive(options.contains(&"-nocase"));
                let re = regex_automata::meta::Regex::builder()
                    .syntax(syntax)
                    .build(pattern)
                    .map_err(|e| {
                        Flow::Error(format!("couldn't compile regular expression: {e}"))
                    })?;
                let group = |caps: &regex_automata::util::captures::Captures, i: usize| {
                    caps.get_group(i).map_or("", |span| &text[span.range()])
                };
                let found: Vec<_> = re
                    .captures_iter(text)
                    .take(if all { usize::MAX } else { 1 })
                    .collect();
                if name == "regexp" {
                    let groups =
                        |caps| (0..re.captures_len()).map(move |i| group(caps, i).to_string());
                    if inline {
                        return Ok(join(&found.iter().flat_map(groups).collect::<Vec<_>>()));
                    }
                    if let Some(caps) = found.last() {
                        for (i, var) in more.iter().enumerate() {
                            self.set(var, group(caps, i));
                        }
                    }
                    return Ok(found.len().to_string());
                }
                let [spec, var @ ..] = more else {
                    return usage("regsub ?options? exp string subSpec ?varName?");
                };
                let (mut out, mut at) = (String::new(), 0);
                for caps in &found {
                    let whole = caps.get_group(0).map_or(0..0, |span| span.range());
                    out.push_str(&text[at..whole.start]);
                    let mut chars = spec.chars().peekable();
                    while let Some(c) = chars.next() {
                        match (c, chars.peek().copied()) {
                            ('&', _) => out.push_str(group(caps, 0)),
                            ('\\', Some(d)) if d.is_ascii_digit() => {
                                out.push_str(group(caps, d as usize - '0' as usize));
                                chars.next();
                            }
                            ('\\', Some(d)) => {
                                out.push(d);
                                chars.next();
                            }
                            _ => out.push(c),
                        }
                    }
                    at = whole.end;
                }
                out.push_str(&text[at..]);
                match var.first() {
                    Some(var) => {
                        self.set(var, &out);
                        Ok(found.len().to_string())
                    }
                    None => Ok(out),
                }
            }
            ("string", 2..) => self.string(args),
            ("switch", 2..) => {
                let options =
                    (args.iter().take_while(|a| a.starts_with('-') && *a != "--")).count();
                let mode = args[..options].last().map_or("-exact", String::as_str);
                let rest = &args[options + (arg(options) == "--") as usize..];
                let (Some(value), cases) = (rest.first(), rest.get(1..).unwrap_or_default()) else {
                    return usage("switch ?options? string pattern body ... ?default body?");
                };
                let cases = match cases {
                    [all] => list(all)?,
                    _ => cases.to_vec(),
                };
                let mut matched = false;
                for (i, case) in cases.chunks(2).enumerate() {
                    let last = i == cases.len().div_ceil(2) - 1;
                    matched |= match mode {
                        _ if case[0] == "default" && last => true,
                        "-glob" => glob(&case[0], value, false),
                        "-exact" => case[0] == *value,
                        other => return error(format!("switch {other} is not supported yet")),
                    };
                    // A body that is `-` is the next one.
                    if matched && case.get(1).is_some_and(|body| body != "-") {
                        return self.eval(host, &case[1]);
                    }
                }
                none
            }
            ("array", 2..) => {
                let elements = self.elements(arg(1));
                let pattern = if args.len() > 2 { arg(2) } else { "*" };
                let chosen = elements.iter().filter(|(k, _)| glob(pattern, k, false));
                match arg(0) {
                    "exists" => Ok((!elements.is_empty() as u8).to_string()),
                    "size" => Ok(elements.len().to_string()),
                    "names" => Ok(join(&chosen.map(|(k, _)| k.clone()).collect::<Vec<_>>())),
                    "get" => Ok(join(
                        &chosen
                            .flat_map(|(k, v)| [k.clone(), v.clone()])
                            .collect::<Vec<_>>(),
                    )),
                    "set" => {
                        for pair in list(arg(2))?.chunks(2) {
                            let value = pair.get(1).map_or("", String::as_str);
                            self.set(&format!("{}({})", arg(1), pair[0]), value);
                        }
                        none
                    }
                    "unset" => {
                        for (element, _) in chosen {
                            let (level, name) = self.resolve(&format!("{}({element})", arg(1)));
                            self.frames[level].0.remove(&name);
                        }
                        none
                    }
                    other => error(format!("array {other} is not supported yet")),
                }
            }
            ("info", 1..) => match arg(0) {
                "exists" => Ok((self.get(arg(1)).is_some() as u8).to_string()),
                "commands" | "procs" => {
                    let pattern = if args.len() > 1 { arg(1) } else { "*" };
                    let builtins = COMMANDS.iter().map(|c| c.to_string());
                    let mut names: Vec<String> = (self.procs.keys().cloned())
                        .chain(builtins.filter(|_| arg(0) == "commands"))
                        .filter(|n| glob(pattern, n, false))
                        .collect();
                    names.sort();
                    Ok(join(&names))
                }
                "args" | "body" => match self.procs.get(arg(1)) {
                    Some((params, _)) if arg(0) == "args" => {
                        let names = params.iter().map(|p| list(p).unwrap_or_default());
                        Ok(join(
                            &names.filter_map(|p| p.first().cloned()).collect::<Vec<_>>(),
                        ))
                    }
                    Some((_, body)) => Ok(body.clone()),
                    None => error(format!("\"{}\" isn't a procedure", arg(1))),
                },
                "level" => Ok(self.level.to_string()),
                "tclversion" => Ok("8.6".into()),
                "patchlevel" => Ok("8.6.0".into()),
                "script" => Ok(self.script.clone()),
                "nameofexecutable" | "hostname" => none,
                other => error(format!("info {other} is not supported yet")),
            },
            ("file", 2..) => {
                let named = home(arg(1));
                let path = std::path::Path::new(&named);
                let text = |p: Option<&std::ffi::OsStr>| {
                    Ok(p.map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default())
                };
                let failed = |e: std::io::Error| Flow::Error(format!("{}: {e}", arg(1)));
                match arg(0) {
                    "exists" => Ok((path.exists() as u8).to_string()),
                    "isfile" => Ok((path.is_file() as u8).to_string()),
                    "isdirectory" => Ok((path.is_dir() as u8).to_string()),
                    "readable" => Ok((std::fs::metadata(path).is_ok() as u8).to_string()),
                    "tail" => text(path.file_name()),
                    "dirname" => match path.parent() {
                        Some(dir) if !dir.as_os_str().is_empty() => text(Some(dir.as_os_str())),
                        Some(_) => Ok(".".into()),
                        None => Ok(arg(1).to_string()),
                    },
                    "extension" => Ok(path
                        .extension()
                        .map(|e| format!(".{}", e.to_string_lossy()))
                        .unwrap_or_default()),
                    "rootname" => text(Some(path.with_extension("").as_os_str())),
                    "join" => {
                        let mut joined = std::path::PathBuf::new();
                        args[1..].iter().for_each(|part| joined.push(part));
                        text(Some(joined.as_os_str()))
                    }
                    "normalize" => {
                        let full = std::path::absolute(path).map_err(failed)?;
                        text(Some(full.as_os_str()))
                    }
                    "mkdir" => {
                        for dir in &args[1..] {
                            std::fs::create_dir_all(dir).map_err(failed)?;
                        }
                        none
                    }
                    "delete" => {
                        for name in args[1..].iter().filter(|a| !a.starts_with('-')) {
                            let path = std::path::Path::new(name);
                            let done = match path.is_dir() {
                                true if args.iter().any(|a| a == "-force") => {
                                    std::fs::remove_dir_all(path)
                                }
                                true => std::fs::remove_dir(path),
                                false if path.exists() => std::fs::remove_file(path),
                                false => Ok(()),
                            };
                            done.map_err(|e| Flow::Error(format!("{name}: {e}")))?;
                        }
                        none
                    }
                    other => error(format!("file {other} is not supported yet")),
                }
            }
            // `glob [-nocomplain] [--] pattern...`
            ("glob", 1..) => {
                let patterns = args.iter().filter(|a| !a.starts_with('-'));
                let found: Vec<String> = (patterns.clone())
                    .flat_map(|p| files(p))
                    .filter(|f| std::path::Path::new(f).exists())
                    .collect();
                match found.is_empty() && arg(0) != "-nocomplain" {
                    true => error(format!(
                        "no files matched glob pattern \"{}\"",
                        patterns.cloned().collect::<Vec<_>>().join(" ")
                    )),
                    false => Ok(join(&found)),
                }
            }
            ("pwd", 0) => match std::env::current_dir() {
                Ok(dir) => Ok(dir.display().to_string()),
                Err(e) => error(e.to_string()),
            },
            ("cd", 1) => match std::env::set_current_dir(home(arg(0))) {
                Ok(()) => none,
                Err(e) => error(format!(
                    "couldn't change working directory to \"{}\": {e}",
                    arg(0)
                )),
            },
            ("source", 1) => match std::fs::read_to_string(home(arg(0))) {
                Ok(script) => {
                    let outer = std::mem::replace(&mut self.script, arg(0).to_string());
                    let result = self.eval(host, &script);
                    self.script = outer;
                    result
                }
                Err(e) => error(format!("couldn't read file \"{}\": {e}", arg(0))),
            },
            ("exec", 1..) => {
                // shortcut: a program and its arguments; no pipes nor redirections.
                if let Some(shell) = args
                    .iter()
                    .find(|a| matches!(a.as_str(), "|" | ">" | "<" | "&"))
                {
                    return error(format!("exec: `{shell}` is not supported yet"));
                }
                match std::process::Command::new(arg(0)).args(&args[1..]).output() {
                    Ok(out) => {
                        let text = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
                        match out.status.success() {
                            true => Ok(text),
                            false => error(format!(
                                "{text}{}child process exited abnormally",
                                String::from_utf8_lossy(&out.stderr)
                            )),
                        }
                    }
                    Err(e) => error(format!("couldn't execute \"{}\": {e}", arg(0))),
                }
            }
            ("clock", 1..) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                match arg(0) {
                    "seconds" => Ok(now.as_secs().to_string()),
                    "milliseconds" => Ok(now.as_millis().to_string()),
                    "microseconds" | "clicks" => Ok(now.as_micros().to_string()),
                    other => error(format!("clock {other} is not supported yet")),
                }
            }
            ("after", 1) => {
                std::thread::sleep(std::time::Duration::from_millis(
                    integer(arg(0))?.max(0) as u64
                ));
                none
            }
            ("package", _) => none,
            _ if COMMANDS.contains(&name) => error(format!("wrong # args for \"{name}\"")),
            _ => error(format!("invalid command name \"{name}\"")),
        }
    }

    fn string(&mut self, args: &[String]) -> Res {
        let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
        let nocase = args.iter().any(|a| a == "-nocase");
        let (a, b) = (arg(args.len() - 2), arg(args.len() - 1));
        let fold = |s: &str| {
            if nocase {
                s.to_lowercase()
            } else {
                s.to_string()
            }
        };
        let flag = |v: bool| Ok((v as u8).to_string());
        let chars: Vec<char> = arg(1).chars().collect();
        let trim = |s: &str, left: bool, right: bool| {
            let set = |c: char| match args.len() {
                3 => arg(2).contains(c),
                _ => c.is_whitespace(),
            };
            let s = if left { s.trim_start_matches(set) } else { s };
            if right { s.trim_end_matches(set) } else { s }.to_string()
        };
        match (arg(0), args.len()) {
            ("length", 2) => Ok(chars.len().to_string()),
            ("equal", 3..) => flag(fold(a) == fold(b)),
            ("compare", 3..) => Ok((fold(a).cmp(&fold(b)) as i8).to_string()),
            ("match", 3..) => flag(glob(a, b, nocase)),
            ("tolower", 2) => Ok(arg(1).to_lowercase()),
            ("totitle", 2) => {
                let first: String = chars
                    .iter()
                    .take(1)
                    .flat_map(|c| c.to_uppercase())
                    .collect();
                Ok(first + &chars.iter().skip(1).collect::<String>().to_lowercase())
            }
            ("toupper", 2) => Ok(arg(1).to_uppercase()),
            ("trim", 2 | 3) => Ok(trim(arg(1), true, true)),
            ("trimleft", 2 | 3) => Ok(trim(arg(1), true, false)),
            ("trimright", 2 | 3) => Ok(trim(arg(1), false, true)),
            ("cat", _) => Ok(args[1..].concat()),
            ("repeat", 3) => Ok(arg(1).repeat(arg(2).parse().unwrap_or(0))),
            ("reverse", 2) => Ok(chars.iter().rev().collect()),
            ("index", 3) => {
                let i = index(arg(2), chars.len())?;
                let found = usize::try_from(i).ok().and_then(|i| chars.get(i));
                Ok(found.map(char::to_string).unwrap_or_default())
            }
            ("range", 4) => {
                let first = index(arg(2), chars.len())?.max(0) as usize;
                let last = index(arg(3), chars.len())?.min(chars.len() as i64 - 1);
                match first as i64 <= last {
                    true => Ok(chars[first..=last as usize].iter().collect()),
                    false => Ok(String::new()),
                }
            }
            ("replace", 4 | 5) => {
                let first = index(arg(2), chars.len())?.max(0) as usize;
                let last = index(arg(3), chars.len())?.min(chars.len() as i64 - 1);
                if first as i64 > last {
                    return Ok(arg(1).to_string());
                }
                let (head, tail) = (&chars[..first], &chars[last as usize + 1..]);
                Ok(head.iter().collect::<String>() + arg(4) + &tail.iter().collect::<String>())
            }
            ("first" | "last", 3 | 4) => {
                let (needle, hay): (Vec<char>, Vec<char>) =
                    (arg(1).chars().collect(), arg(2).chars().collect());
                let fits = |i: &usize| hay[*i..].starts_with(&needle) && !needle.is_empty();
                let mut places = 0..hay.len();
                let found = match (arg(0), args.len()) {
                    ("first", 4) => {
                        let from = index(arg(3), hay.len())?.max(0) as usize;
                        places.find(|i| *i >= from && fits(i))
                    }
                    ("first", _) => places.find(fits),
                    _ => places.rev().find(fits),
                };
                Ok(found.map_or(-1, |i| i as i64).to_string())
            }
            ("map", 3 | 4) => {
                let pairs = list(a)?;
                let (mut out, mut rest) = (String::new(), b);
                'text: while let Some(c) = rest.chars().next() {
                    for pair in pairs.chunks(2).filter(|p| !p[0].is_empty()) {
                        let hit = match nocase {
                            true => rest.to_lowercase().starts_with(&pair[0].to_lowercase()),
                            false => rest.starts_with(&pair[0]),
                        };
                        if hit {
                            out.push_str(pair.get(1).map_or("", String::as_str));
                            rest = &rest[pair[0].len()..];
                            continue 'text;
                        }
                    }
                    out.push(c);
                    rest = &rest[c.len_utf8()..];
                }
                Ok(out)
            }
            ("is", 3..) => {
                let all = |test: fn(char) -> bool| !b.is_empty() && b.chars().all(test);
                let strict = args.iter().any(|o| o == "-strict");
                if b.is_empty() {
                    return flag(!strict);
                }
                match arg(1) {
                    "integer" | "wideinteger" | "entier" => flag(matches!(num(b), Num::I(_))),
                    "double" => flag(float(&num(b)).is_some()),
                    "boolean" | "true" | "false" => flag(truthy(&num(b)).is_ok()),
                    "digit" => flag(all(|c| c.is_ascii_digit())),
                    "alpha" => flag(all(char::is_alphabetic)),
                    "alnum" => flag(all(char::is_alphanumeric)),
                    "space" => flag(all(char::is_whitespace)),
                    "upper" => flag(all(char::is_uppercase)),
                    "lower" => flag(all(char::is_lowercase)),
                    "xdigit" => flag(all(|c| c.is_ascii_hexdigit())),
                    "list" => flag(list(b).is_ok()),
                    other => error(format!("string is {other} is not supported yet")),
                }
            }
            (other, _) => error(format!(
                "string {other} is not supported yet, or has wrong # args"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wildcards in the directories of a path and in its file name, and `~`.
    #[test]
    fn wildcards_and_home() {
        let root = std::env::temp_dir().join(format!("vdbg-files-{}", std::process::id()));
        for file in [
            "ip_a/rtl/x.vhd",
            "ip_b/rtl/y.vhd",
            "ip_b/rtl/z.v",
            "doc/rtl/.hidden.vhd",
        ] {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let at = |tail: &str| format!("{}/{tail}", root.display());
        assert_eq!(
            files(&at("ip_*/rtl/*.vhd")),
            [at("ip_a/rtl/x.vhd"), at("ip_b/rtl/y.vhd")]
        );
        assert_eq!(files(&at("*/rtl/z.v")), [at("ip_b/rtl/z.v")]);
        assert_eq!(files(&at("ip_?/rtl/[xy].vhd")).len(), 2);
        // Nothing matches: the name as it was, for the error message.
        assert_eq!(files(&at("ip_*/src/*.vhd")), [at("ip_*/src/*.vhd")]);
        assert_eq!(files(&at("ip_a/rtl/x.vhd")), [at("ip_a/rtl/x.vhd")]);
        std::fs::remove_dir_all(&root).unwrap();
        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(super::home("~/a/b.vhd"), format!("{home}/a/b.vhd"));
            assert_eq!(super::home("~"), home);
            assert_eq!(files("~/no such *.vhd"), [format!("{home}/no such *.vhd")]);
        }
        assert_eq!(super::home("a/~/b"), "a/~/b");
        assert_eq!(super::home("~user/b"), "~user/b");
    }
}

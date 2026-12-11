//! Verilog: elaboration of modules, and code for their processes.
//!
//! shortcut: a first slice. Values are vectors of std_ulogic bytes (as VHDL's
//! std_logic_vector, so that nets can be shared with VHDL) and each operator is one call
//! to a kernel helper; compile expressions to machine words when Verilog speed matters.

use vfl_verilog_syntax::{SyntaxKind as VK, SyntaxNode as VNode};

use std::rc::Rc;

use super::*;

/// Where each line of a text with its included files in place comes from: file and line.
type Lines = Vec<(Rc<str>, u32)>;

type Tree = Rc<std::cell::RefCell<HashMap<String, HashMap<String, Sym>>>>;

#[derive(Default)]
pub(super) struct State {
    /// Every module, by name, with the path of its file.
    pub modules: HashMap<String, (VNode, String, Rc<Lines>)>,
    /// What each instance declares, by its path, for names like `tb.dut.ready`.
    tree: Tree,
    /// What `vsim +name[=value]` gave, without the `+`.
    pub plusargs: Vec<String>,
    /// The driver that all procedural assignments to a net share: the last write wins.
    drv: HashMap<u32, u32>,
}

/// A net or a variable: `w` bytes per element at `off` of `net`, declared `[left:right]`.
#[derive(Clone, Copy)]
pub(super) struct Sig {
    pub net: u32,
    pub off: u32,
    pub w: u32,
    left: i64,
    right: i64,
    signed: bool,
    /// The elements of a memory `[aleft:aright]`, or 0.
    elems: u32,
    aleft: i64,
    aright: i64,
}

impl Sig {
    /// A signal of VHDL as a port of a module: a vector `[w-1:0]`.
    pub fn port(net: u32, off: u32, w: u32) -> Sig {
        Sig {
            net,
            off,
            w,
            left: w as i64 - 1,
            right: 0,
            signed: false,
            elems: 0,
            aleft: 0,
            aright: 0,
        }
    }
}

#[derive(Clone)]
enum Sym {
    Param(i64),
    Sig(Sig),
    /// A task or a function: its declaration.
    Sub(VNode),
}

struct Scope {
    syms: HashMap<String, Sym>,
    /// The ports of the module, in order.
    ports: Vec<String>,
    file: String,
    lines: Rc<Lines>,
    tree: Tree,
    path: String,
}

/// Part of a signal: `w` bytes at `pos` of its net, which must lie within `lo..hi`.
struct Sel {
    sig: Sig,
    pos: V,
    w: u32,
    lo: u32,
    hi: u32,
}

const X: u8 = 1;
const Z: u8 = 4;

fn kids(n: &VNode) -> Vec<VNode> {
    n.children().collect()
}

/// The texts of the tokens directly in `n`: keywords and operators.
fn toks(n: &VNode) -> Vec<String> {
    n.children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_string())
        .collect()
}

fn has_tok(n: &VNode, text: &str) -> bool {
    toks(n).iter().any(|t| t == text)
}

fn kid(n: &VNode, kind: VK) -> Option<VNode> {
    n.children().find(|c| c.kind() == kind)
}

/// The identifier of a `NAME` or `NAME_REF` in or at `n`.
fn ident(n: &VNode) -> Option<String> {
    let name = if matches!(n.kind(), VK::NAME | VK::NAME_REF) {
        Some(n.clone())
    } else {
        n.children()
            .find(|c| matches!(c.kind(), VK::NAME | VK::NAME_REF))
    };
    name.map(|n| n.text().to_string().trim().to_string())
}

/// The file and the line where `n` starts: an included file has lines of its own.
fn place<'s>(sc: &'s Scope, n: &VNode) -> (&'s str, u32) {
    let start = usize::from(n.text_range().start());
    let text = n.ancestors().last().map(|r| r.text().to_string());
    let line = text.map_or(0, |t| t.get(..start).map_or(0, |t| t.matches('\n').count()));
    match sc.lines.get(line) {
        Some((file, line)) => (file, *line),
        None => (&sc.file, line as u32 + 1),
    }
}

fn verr<T>(sc: &Scope, n: &VNode, msg: &str) -> R<T> {
    let (file, line) = place(sc, n);
    Err(format!("{file}({line}): {msg}"))
}

fn unsupported<T>(sc: &Scope, n: &VNode, what: &str) -> R<T> {
    verr(sc, n, &format!("{what} is not supported yet in Verilog"))
}

/// The bits of a number, most significant first, and whether it is signed.
fn number(text: &str) -> Option<(Vec<u8>, bool)> {
    let text: String = text
        .chars()
        .filter(|c| *c != '_' && !c.is_whitespace())
        .collect();
    let Some((size, rest)) = text.split_once('\'') else {
        let v: u64 = text.parse().ok()?;
        let width = if v >> 31 == 0 { 32 } else { 64 };
        return Some((
            (0..width).rev().map(|i| 2 + ((v >> i) & 1) as u8).collect(),
            true,
        ));
    };
    let rest = rest.to_ascii_lowercase();
    let (signed, rest) = match rest.strip_prefix('s') {
        Some(r) => (true, r),
        None => (false, rest.as_str()),
    };
    let (base, digits) = rest.split_at(1);
    let per = match base {
        "b" => 1,
        "o" => 3,
        "h" => 4,
        "d" => 0,
        _ => return None,
    };
    let mut bits = vec![];
    if per == 0 {
        match digits {
            "x" => bits.push(X),
            "z" | "?" => bits.push(Z),
            _ => {
                let v: u128 = digits.parse().ok()?;
                bits.extend(
                    (0..128)
                        .rev()
                        .map(|i| 2 + ((v >> i) & 1) as u8)
                        .skip_while(|b| *b == 2),
                );
                bits.insert(0, 2);
            }
        }
    }
    for c in digits.chars().filter(|_| per > 0) {
        match c {
            'x' => bits.extend(std::iter::repeat_n(X, per)),
            'z' | '?' => bits.extend(std::iter::repeat_n(Z, per)),
            _ => {
                let v = c.to_digit(1 << per)?;
                bits.extend((0..per).rev().map(|i| 2 + ((v >> i) & 1) as u8));
            }
        }
    }
    let width: usize = if size.is_empty() {
        bits.len().max(32)
    } else {
        size.parse().ok()?
    };
    // A number shorter than its size is extended with 0, or with its X or Z.
    let fill = match bits.first() {
        Some(&b) if b == X || b == Z => b,
        _ => 2,
    };
    while bits.len() < width {
        bits.insert(0, fill);
    }
    Some((bits[bits.len() - width..].to_vec(), signed))
}

fn bits_of(v: i128, w: u32) -> Vec<u8> {
    (0..w)
        .rev()
        .map(|i| {
            if i < 127 {
                2 + ((v >> i) & 1) as u8
            } else {
                2 + (v < 0) as u8
            }
        })
        .collect()
}

fn resize(bits: &[u8], w: u32, signed: bool) -> Vec<u8> {
    let fill = if signed {
        bits.first().copied().unwrap_or(2)
    } else {
        2
    };
    let mut out = vec![fill; (w as usize).saturating_sub(bits.len())];
    out.extend_from_slice(&bits[bits.len().saturating_sub(w as usize)..]);
    out
}

fn string_bits(text: &str) -> Vec<u8> {
    unescape(text)
        .bytes()
        .flat_map(|b| (0..8).rev().map(move |i| 2 + ((b >> i) & 1)))
        .collect()
}

/// The text of a string literal.
fn unescape(literal: &str) -> String {
    let inner = literal.trim().trim_start_matches('"').trim_end_matches('"');
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\').1.then(|| chars.next()).flatten() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push(c),
        }
    }
    out
}

/// The operator of a unary, binary or assignment expression.
fn op_of(n: &VNode) -> String {
    toks(n)
        .into_iter()
        .find(|t| !matches!(t.as_str(), "(" | ")" | ";"))
        .unwrap_or_default()
}

/// A constant expression: parameters, numbers and operators on them.
fn konst(sc: &Scope, n: &VNode) -> R<i64> {
    let k = kids(n);
    match n.kind() {
        VK::LITERAL => {
            let (bits, signed) = number(&n.text().to_string())
                .ok_or(())
                .or_else(|()| verr(sc, n, "malformed number"))?;
            if bits.iter().any(|b| *b == X || *b == Z) {
                return verr(sc, n, "a constant with unknown bits");
            }
            let v = bits
                .iter()
                .fold(0i128, |acc, b| (acc << 1) | (*b == 3) as i128);
            let sign = signed && bits[0] == 3 && bits.len() < 127;
            Ok((if sign { v - (1i128 << bits.len()) } else { v }) as i64)
        }
        VK::NAME_REF => match sc.syms.get(n.text().to_string().trim()) {
            Some(Sym::Param(v)) => Ok(*v),
            _ => verr(
                sc,
                n,
                &format!("`{}` is not a constant", n.text().to_string().trim()),
            ),
        },
        VK::PAREN_EXPR if k.len() == 1 => konst(sc, &k[0]),
        VK::UNARY_EXPR if k.len() == 1 => {
            let v = konst(sc, &k[0])?;
            match op_of(n).as_str() {
                "-" => Ok(v.wrapping_neg()),
                "+" => Ok(v),
                "!" => Ok((v == 0) as i64),
                "~" => Ok(!v),
                _ => verr(sc, n, "this operator in a constant"),
            }
        }
        VK::BINARY_EXPR if k.len() == 2 => {
            let (a, b) = (konst(sc, &k[0])?, konst(sc, &k[1])?);
            Ok(match op_of(n).as_str() {
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" | "%" if b == 0 => return verr(sc, n, "division by zero in a constant"),
                "/" => a / b,
                "%" => a % b,
                "**" => a.wrapping_pow(b.clamp(0, 63) as u32),
                "<<" | "<<<" => a.wrapping_shl(b as u32),
                ">>" | ">>>" => a.wrapping_shr(b as u32),
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                "<=" => (a <= b) as i64,
                ">" => (a > b) as i64,
                ">=" => (a >= b) as i64,
                "&&" => (a != 0 && b != 0) as i64,
                "||" => (a != 0 || b != 0) as i64,
                "&" => a & b,
                "|" => a | b,
                "^" => a ^ b,
                _ => return verr(sc, n, "this operator in a constant"),
            })
        }
        VK::CONDITIONAL_EXPR if k.len() == 3 => {
            konst(sc, &k[if konst(sc, &k[0])? != 0 { 1 } else { 2 }])
        }
        VK::CONCAT_EXPR => k.iter().try_fold(0i64, |acc, c| {
            let w = width(sc, c)?.0;
            Ok(acc.checked_shl(w).unwrap_or(0)
                | konst(sc, c)? & (1i64.checked_shl(w).unwrap_or(0).wrapping_sub(1)))
        }),
        VK::CALL_EXPR if n.text().to_string().trim_start().starts_with("$clog2") => {
            let arg = kid(n, VK::ARG_LIST)
                .and_then(|a| a.children().next())
                .ok_or(())
                .or_else(|()| verr(sc, n, "$clog2 needs an argument"))?;
            let v = konst(sc, &arg)?.max(1) as u64;
            Ok((64 - (v - 1).leading_zeros()) as i64)
        }
        VK::CALL_EXPR => {
            let name = k.first().map(|h| h.text().to_string().trim().to_string());
            let Some(Sym::Sub(decl)) = sc.syms.get(&name.clone().unwrap_or_default()) else {
                return verr(sc, n, "this is not a constant expression");
            };
            let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
            let args = args.iter().map(|a| konst(sc, a)).collect::<R<Vec<_>>>()?;
            kcall(sc, n, &name.unwrap_or_default(), decl, &args)
        }
        _ => verr(sc, n, "this is not a constant expression"),
    }
}

/// A function in a constant expression (`localparam W = log2(DEPTH);`), run on integers.
/// shortcut: every variable is a 64 bit integer whatever its declaration, and only whole
/// variables are assigned; compile the function when a design needs more.
fn kcall(sc: &Scope, at: &VNode, name: &str, decl: &VNode, args: &[i64]) -> R<i64> {
    if decl.kind() != VK::FUNCTION_DECL {
        return verr(sc, at, &format!("`{name}` is a task, it has no value"));
    }
    let mut inner = Scope {
        syms: sc.syms.clone(),
        ports: vec![],
        file: sc.file.clone(),
        lines: sc.lines.clone(),
        tree: sc.tree.clone(),
        path: sc.path.clone(),
    };
    inner.syms.insert(name.to_string(), Sym::Param(0));
    let names = |d: &VNode| -> Vec<String> {
        let declared = d.children().filter(|c| c.kind() == VK::DECLARATOR);
        declared.filter_map(|c| ident(&c)).collect()
    };
    let mut formals = vec![];
    let listed = kid(decl, VK::PORT_LIST)
        .map(|l| kids(&l))
        .unwrap_or_default();
    for d in listed.iter().chain(kids(decl).iter()) {
        match d.kind() {
            VK::PORT => formals.extend(ident(d)),
            VK::PORT_DECL => formals.extend(names(d)),
            VK::DATA_DECL | VK::LOCAL_DECL => {
                inner
                    .syms
                    .extend(names(d).into_iter().map(|v| (v, Sym::Param(0))));
            }
            _ => {}
        }
    }
    if formals.len() != args.len() {
        let (takes, given) = (formals.len(), args.len());
        return verr(
            sc,
            at,
            &format!("`{name}` takes {takes} arguments, {given} are given"),
        );
    }
    inner
        .syms
        .extend(formals.into_iter().zip(args.iter().map(|a| Sym::Param(*a))));
    let mut steps = 0;
    for stmt in decl.children().filter(|c| !is_declaration(c)) {
        kstmt(&mut inner, &stmt, &mut steps)?;
    }
    match inner.syms.get(name) {
        Some(Sym::Param(v)) => Ok(*v),
        _ => verr(sc, at, "internal: the result of the function is gone"),
    }
}

/// What a task or a function holds that is not one of its statements.
fn is_declaration(n: &VNode) -> bool {
    matches!(
        n.kind(),
        VK::NAME
            | VK::DATA_TYPE
            | VK::PORT_LIST
            | VK::PORT_DECL
            | VK::DATA_DECL
            | VK::LOCAL_DECL
            | VK::END_LABEL
    )
}

/// A statement of a function in a constant expression.
fn kstmt(sc: &mut Scope, n: &VNode, steps: &mut u32) -> R<()> {
    let k = kids(n);
    *steps += 1;
    if *steps > 1_000_000 {
        return verr(sc, n, "this constant function does not end");
    }
    match (n.kind(), k.as_slice()) {
        (VK::NULL_STMT, _) => Ok(()),
        (VK::BLOCK_STMT, _) => {
            (k.iter().filter(|c| !is_declaration(c))).try_for_each(|c| kstmt(sc, c, steps))
        }
        (VK::BLOCKING_ASSIGN | VK::ASSIGN_EXPR, [target, value])
            if target.kind() == VK::NAME_REF =>
        {
            let v = konst(sc, value)?;
            match sc.syms.get_mut(target.text().to_string().trim()) {
                Some(Sym::Param(p)) => *p = v,
                _ => {
                    return verr(
                        sc,
                        target,
                        "a constant function assigns its own variables only",
                    );
                }
            }
            Ok(())
        }
        (VK::IF_STMT, [cond, then, ..]) => {
            if konst(sc, cond)? != 0 {
                kstmt(sc, then, steps)
            } else if let Some(other) = k.get(2).and_then(|e| e.children().next()) {
                kstmt(sc, &other, steps)
            } else {
                Ok(())
            }
        }
        (VK::FOR_STMT, [init, cond, step, body]) => {
            kstmt(sc, init, steps)?;
            while konst(sc, cond)? != 0 {
                kstmt(sc, body, steps)?;
                kstmt(sc, step, steps)?;
            }
            Ok(())
        }
        (VK::WHILE_STMT, [cond, body]) => {
            while konst(sc, cond)? != 0 {
                kstmt(sc, body, steps)?;
            }
            Ok(())
        }
        _ => unsupported(sc, n, "this statement in a constant function"),
    }
}

/// The `[left:right]` of a dimension.
fn dimension(sc: &Scope, n: Option<VNode>) -> R<(i64, i64)> {
    let Some(d) = n else { return Ok((0, 0)) };
    match kids(&d).as_slice() {
        [l, r] => Ok((konst(sc, l)?, konst(sc, r)?)),
        // `[n]`, of an array: 0 to n-1.
        [size] => Ok((0, konst(sc, size)? - 1)),
        _ => unsupported(sc, &d, "this dimension"),
    }
}

fn span(l: i64, r: i64) -> u32 {
    (l - r).unsigned_abs() as u32 + 1
}

/// What `scope.name` is, with `scope` an instance below this one, below one of those
/// above it, or from the top: `dut.ready`, `tb.dut.core.ready`.
/// shortcut: what is declared in the modules of Verilog, not in generate loops nor in VHDL.
fn hierarchical(sc: &Scope, n: &VNode) -> Option<Sym> {
    let text: String = n.text().to_string().split_whitespace().collect();
    let (scope, name) = text.rsplit_once('.')?;
    let scope = scope.replace('.', "/");
    let tree = sc.tree.borrow();
    let mut base = sc.path.as_str();
    loop {
        if let Some(found) = tree
            .get(&format!("{base}/{scope}"))
            .and_then(|s| s.get(name))
        {
            return Some(found.clone());
        }
        base = base.rsplit_once('/')?.0;
    }
}

fn signal(sc: &Scope, n: &VNode) -> R<Sig> {
    let name = n.text().to_string().trim().to_string();
    let found = match n.kind() {
        VK::FIELD_EXPR => hierarchical(sc, n),
        _ => sc.syms.get(&name).cloned(),
    };
    match found {
        Some(Sym::Sig(s)) => Ok(s),
        Some(Sym::Param(_)) => verr(sc, n, &format!("`{name}` is a parameter, not a signal")),
        Some(Sym::Sub(_)) => verr(
            sc,
            n,
            &format!("`{name}` is a task or a function, not a signal"),
        ),
        None => verr(sc, n, &format!("`{name}` is not declared")),
    }
}

/// The signal a name or select reads or writes, and the width of the selected part.
fn shape(sc: &Scope, n: &VNode) -> R<(Sig, u32)> {
    match n.kind() {
        VK::NAME_REF | VK::FIELD_EXPR => signal(sc, n).map(|s| (s, s.w)),
        VK::INDEX_EXPR => {
            let k = kids(n);
            let (s, _) = shape(sc, &k[0])?;
            if s.elems > 0 {
                return Ok((Sig { elems: 0, ..s }, s.w));
            }
            let w = match (k.len(), has_tok(n, ":")) {
                (3, true) => span(konst(sc, &k[1])?, konst(sc, &k[2])?),
                (3, false) => konst(sc, &k[2])?.max(1) as u32,
                _ => 1,
            };
            Ok((s, w))
        }
        _ => verr(sc, n, "expected a signal"),
    }
}

fn is_system(n: &VNode, name: &str) -> bool {
    n.text().to_string().trim() == name
}

/// The width an expression has on its own, and whether it is signed.
fn width(sc: &Scope, n: &VNode) -> R<(u32, bool)> {
    let k = kids(n);
    let both = |a: (u32, bool), b: (u32, bool)| (a.0.max(b.0), a.1 && b.1);
    match n.kind() {
        VK::LITERAL if n.text().to_string().trim_start().starts_with('"') => Ok((
            string_bits(&n.text().to_string()).len().max(8) as u32,
            false,
        )),
        VK::LITERAL => match number(&n.text().to_string()) {
            Some((bits, signed)) => Ok((bits.len() as u32, signed)),
            None => unsupported(sc, n, "this literal"),
        },
        VK::NAME_REF
            if is_system(n, "$time") || is_system(n, "$realtime") || is_system(n, "$stime") =>
        {
            Ok((64, false))
        }
        VK::NAME_REF | VK::FIELD_EXPR => match sc.syms.get(n.text().to_string().trim()) {
            Some(Sym::Param(_)) => Ok((32, true)),
            _ => {
                let s = signal(sc, n)?;
                if s.elems > 0 {
                    return verr(sc, n, "a memory needs an index");
                }
                Ok((s.w, s.signed))
            }
        },
        VK::INDEX_EXPR => shape(sc, n).map(|(_, w)| (w, false)),
        VK::PAREN_EXPR if k.len() == 1 => width(sc, &k[0]),
        VK::UNARY_EXPR if k.len() == 1 => match op_of(n).as_str() {
            "-" | "+" | "~" => width(sc, &k[0]),
            _ => Ok((1, false)),
        },
        VK::BINARY_EXPR if k.len() == 2 => match op_of(n).as_str() {
            "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "~^" | "^~" => {
                Ok(both(width(sc, &k[0])?, width(sc, &k[1])?))
            }
            "<<" | ">>" | "<<<" | ">>>" | "**" => width(sc, &k[0]),
            _ => Ok((1, false)),
        },
        VK::CONDITIONAL_EXPR if k.len() == 3 => Ok(both(width(sc, &k[1])?, width(sc, &k[2])?)),
        VK::CONCAT_EXPR => k
            .iter()
            .try_fold(0, |sum, c| Ok(sum + width(sc, c)?.0))
            .map(|w| (w, false)),
        VK::REPLICATION_EXPR if k.len() == 2 => {
            Ok((konst(sc, &k[0])?.max(0) as u32 * width(sc, &k[1])?.0, false))
        }
        VK::CALL_EXPR => {
            let name = k
                .first()
                .map(|h| h.text().to_string().trim().to_string())
                .unwrap_or_default();
            let arg = kid(n, VK::ARG_LIST).and_then(|a| a.children().next());
            match (name.as_str(), arg) {
                ("$signed", Some(a)) => Ok((width(sc, &a)?.0, true)),
                ("$unsigned", Some(a)) => Ok((width(sc, &a)?.0, false)),
                ("$clog2" | "$test$plusargs" | "$value$plusargs", _) => Ok((32, true)),
                ("$time" | "$realtime" | "$stime", _) => Ok((64, false)),
                _ if let Some(Sym::Sub(decl)) = sc.syms.get(&name) => {
                    let (range, signed, _) = data_type(sc, kid(decl, VK::DATA_TYPE).as_ref())?;
                    Ok((span(range.0, range.1), signed))
                }
                _ => unsupported(sc, n, &format!("a call of `{name}`")),
            }
        }
        _ => unsupported(sc, n, "this expression"),
    }
}

impl Fx<'_, '_, '_> {
    fn vconst(&mut self, bits: &[u8]) -> V {
        let p = self.cx.k.alloc(bits.len());
        // SAFETY: just allocated with this length.
        unsafe { std::slice::from_raw_parts_mut(p, bits.len()) }.copy_from_slice(bits);
        V::K(p as i64)
    }

    fn vresize(&mut self, src: V, from: u32, to: u32, signed: bool) -> V {
        if from == to {
            return src;
        }
        let dst = self.temp(to);
        self.call(
            rt::rt_num_resize as *const () as usize,
            &[
                dst,
                V::K(to as i64),
                src,
                V::K(from as i64),
                V::K(signed as i64),
            ],
        );
        dst
    }

    /// An expression as an integer: an index, a count, a delay.
    fn vint(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        if let Ok(v) = konst(sc, n) {
            return Ok(V::K(v));
        }
        let (w, signed) = width(sc, n)?;
        let a = self.vev(sc, n, w, signed)?;
        Ok(self.call(
            rt::rt_num_to_int as *const () as usize,
            &[a, V::K(w as i64), V::K(signed as i64)],
        ))
    }

    /// Whether an expression is true.
    fn vcond(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        let (w, signed) = width(sc, n)?;
        let a = self.vev(sc, n, w, signed)?;
        Ok(self.call(rt::rt_vl_true as *const () as usize, &[a, V::K(w as i64)]))
    }

    /// Where a name or select is in its net.
    fn vsel(&mut self, sc: &Scope, n: &VNode) -> R<Sel> {
        if matches!(n.kind(), VK::NAME_REF | VK::FIELD_EXPR) {
            let s = signal(sc, n)?;
            return Ok(Sel {
                sig: s,
                pos: V::K(s.off as i64),
                w: s.w,
                lo: s.off,
                hi: s.off + s.w * s.elems.max(1),
            });
        }
        let k = kids(n);
        if n.kind() != VK::INDEX_EXPR || k.len() < 2 {
            return verr(sc, n, "expected a signal");
        }
        let base = self.vsel(sc, &k[0])?;
        let s = base.sig;
        let down = s.left >= s.right;
        if s.elems > 0 {
            let i = self.vint(sc, &k[1])?;
            let e = if s.aleft <= s.aright {
                self.ibin(Op::Sub, i, V::K(s.aleft))
            } else {
                self.ibin(Op::Sub, V::K(s.aleft), i)
            };
            let at = self.ibin(Op::Mul, e, V::K(s.w as i64));
            return Ok(Sel {
                sig: Sig { elems: 0, ..s },
                pos: self.ibin(Op::Add, base.pos, at),
                w: s.w,
                ..base
            });
        }
        // The index of the leftmost selected bit, and how many bits.
        let (first, w) = match (k.len(), has_tok(n, ":"), has_tok(n, "+:")) {
            (3, true, _) => (
                V::K(konst(sc, &k[1])?),
                span(konst(sc, &k[1])?, konst(sc, &k[2])?),
            ),
            (3, _, up) => {
                let (i, w) = (self.vint(sc, &k[1])?, konst(sc, &k[2])?.max(1));
                // `[i +: w]` goes up from i, `[i -: w]` down from i.
                let first = match (up, down) {
                    (true, true) => self.ibin(Op::Add, i, V::K(w - 1)),
                    (false, false) => self.ibin(Op::Sub, i, V::K(w - 1)),
                    _ => i,
                };
                (first, w as u32)
            }
            _ => (self.vint(sc, &k[1])?, 1),
        };
        let rel = if down {
            self.ibin(Op::Sub, V::K(s.left), first)
        } else {
            self.ibin(Op::Sub, first, V::K(s.left))
        };
        Ok(Sel {
            pos: self.ibin(Op::Add, base.pos, rel),
            w,
            ..base
        })
    }

    /// The value of a name or select: its address.
    fn vread(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        let sel = self.vsel(sc, n)?;
        if sel.sig.elems > 0 {
            return verr(sc, n, "a memory needs an index");
        }
        let cur = self.cx.k.nets[sel.sig.net as usize].cur as i64;
        match sel.pos {
            V::K(p) if p >= sel.lo as i64 && p + sel.w as i64 <= sel.hi as i64 => {
                self.reads.push((sel.sig.net, p as u32, sel.w));
                Ok(V::K(cur + p))
            }
            V::K(_) => Ok(self.vconst(&vec![X; sel.w as usize])),
            pos => {
                self.reads.push((sel.sig.net, sel.lo, sel.hi - sel.lo));
                let dst = self.temp(sel.w);
                self.call(
                    rt::rt_vl_sel as *const () as usize,
                    &[
                        dst,
                        V::K(cur),
                        pos,
                        V::K(sel.w as i64),
                        V::K(sel.lo as i64),
                        V::K(sel.hi as i64),
                    ],
                );
                Ok(dst)
            }
        }
    }

    /// The value of an expression as `w` bits, extended as `signed` says: the address of `w` bytes.
    fn vev(&mut self, sc: &Scope, n: &VNode, w: u32, signed: bool) -> R<V> {
        let k = kids(n);
        let len = V::K(w as i64);
        // An operand with a width of its own, then brought to `w` bits.
        let own = |fx: &mut Self, n: &VNode| -> R<(V, u32)> {
            let (ow, os) = width(sc, n)?;
            Ok((fx.vev(sc, n, ow, os)?, ow))
        };
        match n.kind() {
            VK::LITERAL if n.text().to_string().trim_start().starts_with('"') => {
                let bits = string_bits(&n.text().to_string());
                Ok(self.vconst(&resize(&bits, w, false)))
            }
            VK::LITERAL => {
                let (bits, s) = number(&n.text().to_string())
                    .ok_or(())
                    .or_else(|()| unsupported(sc, n, "this literal"))?;
                // `'bx` is X, and `'bz` Z, however wide the expression is.
                let unknown = n.text().to_string().trim_start().starts_with('\'')
                    && matches!(bits.first(), Some(&X) | Some(&Z));
                Ok(self.vconst(&resize(&bits, w, s && signed || unknown)))
            }
            VK::NAME_REF | VK::CALL_EXPR
                if n.text().to_string().trim_start().starts_with("$time")
                    || is_system(n, "$realtime")
                    || is_system(n, "$stime") =>
            {
                let now = self.call(rt::rt_now as *const () as usize, &[]);
                let t = self.ibin(Op::Div, now, V::K(self.cx.k.vl_scale.0.max(1) as i64));
                let dst = self.temp(64);
                self.call(
                    rt::rt_num_from_int as *const () as usize,
                    &[dst, V::K(64), t],
                );
                Ok(self.vresize(dst, 64, w, false))
            }
            VK::NAME_REF | VK::FIELD_EXPR => match sc.syms.get(n.text().to_string().trim()) {
                Some(Sym::Param(v)) => Ok(self.vconst(&bits_of(*v as i128, w))),
                _ => {
                    let s = signal(sc, n)?;
                    let a = self.vread(sc, n)?;
                    Ok(self.vresize(a, s.w, w, signed && s.signed))
                }
            },
            VK::INDEX_EXPR => {
                let (_, sw) = shape(sc, n)?;
                let a = self.vread(sc, n)?;
                Ok(self.vresize(a, sw, w, false))
            }
            VK::PAREN_EXPR if k.len() == 1 => self.vev(sc, &k[0], w, signed),
            VK::UNARY_EXPR if k.len() == 1 => {
                let dst = self.temp(w);
                match op_of(n).as_str() {
                    "+" => return self.vev(sc, &k[0], w, signed),
                    "~" => {
                        let a = self.vev(sc, &k[0], w, signed)?;
                        self.call(rt::rt_vec_not as *const () as usize, &[dst, a, len]);
                    }
                    "-" => {
                        let a = self.vev(sc, &k[0], w, signed)?;
                        let zero = self.vconst(&vec![2; w as usize]);
                        self.call(
                            rt::rt_vl_arith as *const () as usize,
                            &[V::K(1), dst, zero, a, len, V::K(signed as i64)],
                        );
                    }
                    op => {
                        let Some(code) = ["&", "|", "^", "~&", "~|", "~^", "!"]
                            .iter()
                            .position(|o| *o == op || op == "^~" && *o == "~^")
                        else {
                            return unsupported(sc, n, &format!("the operator `{op}`"));
                        };
                        let (a, aw) = own(self, &k[0])?;
                        self.call(
                            rt::rt_vl_reduce as *const () as usize,
                            &[V::K(code as i64), dst, len, a, V::K(aw as i64)],
                        );
                    }
                }
                Ok(dst)
            }
            VK::BINARY_EXPR if k.len() == 2 => {
                let dst = self.temp(w);
                let op = op_of(n);
                let arith = ["+", "-", "*", "/", "%"].iter().position(|o| *o == op);
                let compare = ["==", "!=", "<", "<=", ">", ">=", "===", "!=="]
                    .iter()
                    .position(|o| *o == op);
                let table = match op.as_str() {
                    "&" | "&&" => Some(&rt::AND),
                    "|" | "||" => Some(&rt::OR),
                    "^" => Some(&rt::XOR),
                    "~^" | "^~" => Some(&rt::XNOR),
                    _ => None,
                };
                if let Some(code) = arith {
                    let (a, b) = (
                        self.vev(sc, &k[0], w, signed)?,
                        self.vev(sc, &k[1], w, signed)?,
                    );
                    self.call(
                        rt::rt_vl_arith as *const () as usize,
                        &[V::K(code as i64), dst, a, b, len, V::K(signed as i64)],
                    );
                } else if let Some(code) = compare {
                    let ((lw, ls), (rw, rs)) = (width(sc, &k[0])?, width(sc, &k[1])?);
                    let (m, s) = (lw.max(rw), ls && rs);
                    let (a, b) = (self.vev(sc, &k[0], m, s)?, self.vev(sc, &k[1], m, s)?);
                    self.call(
                        rt::rt_vl_cmp as *const () as usize,
                        &[
                            V::K(code as i64),
                            dst,
                            len,
                            a,
                            b,
                            V::K(m as i64),
                            V::K(s as i64),
                        ],
                    );
                } else if op == "&&" || op == "||" {
                    // Each side as one bit: whether it is not zero.
                    let (ta, tb) = (self.temp(w), self.temp(w));
                    for (side, t) in [(&k[0], ta), (&k[1], tb)] {
                        let (a, aw) = own(self, side)?;
                        self.call(
                            rt::rt_vl_reduce as *const () as usize,
                            &[V::K(7), t, len, a, V::K(aw as i64)],
                        );
                    }
                    self.call(
                        rt::rt_vec_logic as *const () as usize,
                        &[V::K(table.unwrap().as_ptr() as i64), dst, ta, tb, len],
                    );
                } else if let Some(table) = table {
                    let (a, b) = (
                        self.vev(sc, &k[0], w, signed)?,
                        self.vev(sc, &k[1], w, signed)?,
                    );
                    self.call(
                        rt::rt_vec_logic as *const () as usize,
                        &[V::K(table.as_ptr() as i64), dst, a, b, len],
                    );
                } else if matches!(op.as_str(), "<<" | "<<<" | ">>" | ">>>") {
                    let a = self.vev(sc, &k[0], w, signed)?;
                    let (by, bw) = own(self, &k[1])?;
                    let (code, arithmetic) =
                        (op.starts_with('>') as i64, (op == ">>>" && signed) as i64);
                    self.call(
                        rt::rt_vl_shift as *const () as usize,
                        &[
                            V::K(code),
                            dst,
                            a,
                            len,
                            V::K(arithmetic),
                            by,
                            V::K(bw as i64),
                        ],
                    );
                } else {
                    return unsupported(sc, n, &format!("the operator `{op}`"));
                }
                Ok(dst)
            }
            VK::CONDITIONAL_EXPR if k.len() == 3 => {
                // An unknown condition gives both values, merged bit by bit.
                let dst = self.temp(w);
                let (cw, cs) = width(sc, &k[0])?;
                let c = self.vev(sc, &k[0], cw, cs)?;
                let c = self.call(rt::rt_vl_cond as *const () as usize, &[c, V::K(cw as i64)]);
                let (yes, then, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                let not_false = self.ibin(Op::Ne, c, V::K(0));
                self.branch(not_false, yes, then);
                self.b.switch_to_block(yes);
                let v = self.vev(sc, &k[1], w, signed)?;
                self.call(rt::rt_copy as *const () as usize, &[dst, v, len]);
                self.jump_to_new(then);
                let not_true = self.ibin(Op::Ne, c, V::K(1));
                self.branch(not_true, no, done);
                self.b.switch_to_block(no);
                let v = self.vev(sc, &k[2], w, signed)?;
                let (merge, copy) = (self.b.create_block(), self.b.create_block());
                let unknown = self.ibin(Op::Eq, c, V::K(2));
                self.branch(unknown, merge, copy);
                self.b.switch_to_block(merge);
                self.call(rt::rt_vl_merge as *const () as usize, &[dst, v, len]);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(copy);
                self.call(rt::rt_copy as *const () as usize, &[dst, v, len]);
                self.jump_to_new(done);
                Ok(dst)
            }
            VK::CONCAT_EXPR | VK::REPLICATION_EXPR => {
                let (total, _) = width(sc, n)?;
                let dst = self.temp(total);
                let (times, parts) = match n.kind() {
                    VK::REPLICATION_EXPR if k.len() == 2 => {
                        (konst(sc, &k[0])?.max(0), vec![k[1].clone()])
                    }
                    _ => (1, k),
                };
                let mut at = 0;
                for _ in 0..times {
                    for part in &parts {
                        let (v, pw) = own(self, part)?;
                        let to = self.ibin(Op::Add, dst, V::K(at));
                        self.call(rt::rt_copy as *const () as usize, &[to, v, V::K(pw as i64)]);
                        at += pw as i64;
                    }
                }
                Ok(self.vresize(dst, total, w, false))
            }
            VK::CALL_EXPR => {
                let name = k
                    .first()
                    .map(|h| h.text().to_string().trim().to_string())
                    .unwrap_or_default();
                let arg = kid(n, VK::ARG_LIST).and_then(|a| a.children().next());
                match (name.as_str(), arg) {
                    ("$signed" | "$unsigned", Some(a)) => {
                        let (v, aw) = own(self, &a)?;
                        Ok(self.vresize(v, aw, w, signed && name == "$signed"))
                    }
                    ("$clog2", _) => Ok(self.vconst(&bits_of(konst(sc, n)? as i128, w))),
                    // Whether `vsim +name...` was given: known now.
                    ("$test$plusargs", Some(a)) => {
                        let prefix = unescape(&a.text().to_string());
                        let given = self.cx.vl.plusargs.iter().any(|p| p.starts_with(&prefix));
                        Ok(self.vconst(&bits_of(given as i128, w)))
                    }
                    // `$value$plusargs("NAME=%d", variable)`: the value of `vsim +NAME=...`.
                    ("$value$plusargs", Some(a)) => {
                        let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
                        let format = unescape(&a.text().to_string());
                        let (Some((prefix, kind)), [_, target]) =
                            (format.split_once('%'), &args[..])
                        else {
                            return verr(
                                sc,
                                n,
                                "expected `$value$plusargs(\"NAME=%d\", variable)`",
                            );
                        };
                        let given = self
                            .cx
                            .vl
                            .plusargs
                            .iter()
                            .find_map(|p| p.strip_prefix(prefix));
                        let Some(text) = given.map(String::from) else {
                            return Ok(self.vconst(&vec![2; w as usize]));
                        };
                        let tw = shape(sc, target)?.1;
                        let based = |base: char| number(&format!("{tw}'{base}{text}")).map(|n| n.0);
                        let bits = match kind.trim_start_matches('0').to_ascii_lowercase().as_str()
                        {
                            "d" => text.parse().ok().map(|v| bits_of(v, tw)),
                            "h" | "x" => based('h'),
                            "b" => based('b'),
                            "o" => based('o'),
                            "s" => Some(resize(&string_bits(&text), tw, false)),
                            _ => return unsupported(sc, n, &format!("the format `%{kind}`")),
                        };
                        let Some(bits) = bits else {
                            return verr(
                                sc,
                                n,
                                &format!("+{prefix}{text} is not a `%{kind}` value"),
                            );
                        };
                        let value = self.vconst(&bits);
                        self.vstore(sc, target, value, 0)?;
                        Ok(self.vconst(&bits_of(1, w)))
                    }
                    _ if let Some(Sym::Sub(decl)) = sc.syms.get(&name).cloned() => {
                        let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
                        let Some(result) = self.vcall(sc, n, &name, &decl, &args)? else {
                            return verr(sc, n, &format!("`{name}` is a task, it has no value"));
                        };
                        let at = V::K(self.cx.k.nets[result.net as usize].cur as i64);
                        Ok(self.vresize(at, result.w, w, signed && result.signed))
                    }
                    _ => unsupported(sc, n, &format!("a call of `{name}`")),
                }
            }
            _ => unsupported(sc, n, "this expression"),
        }
    }

    /// Assigns `w` bytes at `val` to a name, a select or a concatenation of them.
    /// `how`: 0 a blocking assignment, 1 a nonblocking one, 2 a continuous one.
    fn vstore(&mut self, sc: &Scope, lhs: &VNode, val: V, how: u8) -> R<()> {
        if lhs.kind() == VK::CONCAT_EXPR {
            let mut at = 0;
            for part in lhs.children() {
                let from = self.ibin(Op::Add, val, V::K(at));
                at += shape(sc, &part)?.1 as i64;
                self.vstore(sc, &part, from, how)?;
            }
            return Ok(());
        }
        let sel = self.vsel(sc, lhs)?;
        if sel.sig.elems > 0 {
            return verr(sc, lhs, "a memory needs an index");
        }
        let net = sel.sig.net;
        let k = &mut self.cx.k;
        let drv = match how {
            // A continuous assignment drives its part of the net; the drivers of a net are resolved.
            2 => {
                let V::K(pos) = sel.pos else {
                    return unsupported(
                        sc,
                        lhs,
                        "a continuous assignment to a part chosen at run time",
                    );
                };
                let drv = *self.drv.entry(net).or_insert_with(|| k.add_driver(net));
                k.drivers[drv as usize].mask[pos as usize..pos as usize + sel.w as usize]
                    .fill(true);
                drv
            }
            _ => {
                let drv = *self
                    .cx
                    .vl
                    .drv
                    .entry(net)
                    .or_insert_with(|| k.add_driver(net));
                // The whole signal, as a part of the net may belong to VHDL.
                k.drivers[drv as usize].mask[sel.lo as usize..sel.hi as usize].fill(true);
                drv
            }
        };
        let (go, skip) = (self.b.create_block(), self.b.create_block());
        let inside = self.call(
            rt::rt_vl_in as *const () as usize,
            &[
                sel.pos,
                V::K(sel.w as i64),
                V::K(sel.lo as i64),
                V::K(sel.hi as i64),
            ],
        );
        self.branch(inside, go, skip);
        self.b.switch_to_block(go);
        match how {
            1 => self.call(
                rt::rt_assign as *const () as usize,
                &[
                    V::K(drv as i64),
                    sel.pos,
                    val,
                    V::K(sel.w as i64),
                    V::K(0),
                    V::K(0),
                ],
            ),
            _ => self.call(
                rt::rt_vl_set as *const () as usize,
                &[V::K(drv as i64), sel.pos, val, V::K(sel.w as i64)],
            ),
        };
        self.jump_to_new(skip);
        Ok(())
    }

    /// A blocking assignment of `val` to a whole signal.
    fn vset(&mut self, s: Sig, val: V) {
        let k = &mut self.cx.k;
        let drv = *self
            .cx
            .vl
            .drv
            .entry(s.net)
            .or_insert_with(|| k.add_driver(s.net));
        k.drivers[drv as usize].mask[s.off as usize..(s.off + s.w) as usize].fill(true);
        self.call(
            rt::rt_vl_set as *const () as usize,
            &[V::K(drv as i64), V::K(s.off as i64), val, V::K(s.w as i64)],
        );
    }

    /// The variables that a block, a task or a function declares, if `decl` is a declaration:
    /// signals of this place in the code, given their initial value each time it runs.
    fn vlocals(&mut self, sc: &Scope, inner: &mut Scope, decl: &VNode) -> R<()> {
        if !matches!(decl.kind(), VK::DATA_DECL | VK::LOCAL_DECL) {
            return Ok(());
        }
        let (range, signed, _) = data_type(sc, kid(decl, VK::DATA_TYPE).as_ref())?;
        for v in decl.children().filter(|c| c.kind() == VK::DECLARATOR) {
            let Some(name) = ident(&v) else {
                return verr(sc, &v, "a declaration without a name");
            };
            if let Some(dim) = kid(&v, VK::DIMENSION) {
                return unsupported(sc, &dim, "a memory declared in a block");
            }
            let sig = new_signal(self.cx, sc, "", range, (0, 0, 0), signed, X);
            if let Some(init) = v.children().filter(|c| c.kind() != VK::NAME).last() {
                let value = self.vev(sc, &init, sig.w, signed)?;
                self.vset(sig, value);
            }
            inner.syms.insert(name, Sym::Sig(sig));
        }
        Ok(())
    }

    /// A call of a task or a function, expanded in place. Its arguments and variables are
    /// signals of this call; gives the one that holds the result of a function.
    /// shortcut: the body sees the names of the caller, and a subprogram cannot call itself.
    fn vcall(
        &mut self,
        sc: &Scope,
        at: &VNode,
        name: &str,
        decl: &VNode,
        args: &[VNode],
    ) -> R<Option<Sig>> {
        let mut inner = Scope {
            syms: sc.syms.clone(),
            ports: vec![],
            file: sc.file.clone(),
            lines: sc.lines.clone(),
            tree: sc.tree.clone(),
            path: sc.path.clone(),
        };
        inner.syms.remove(name);
        let local =
            |fx: &mut Self, inner: &mut Scope, name: String, ty: Option<&VNode>| -> R<Sig> {
                let (range, signed, _) = data_type(sc, ty)?;
                let sig = new_signal(fx.cx, sc, "", range, (0, 0, 0), signed, X);
                inner.syms.insert(name, Sym::Sig(sig));
                Ok(sig)
            };
        let result = match decl.kind() {
            VK::FUNCTION_DECL => Some(local(
                self,
                &mut inner,
                name.to_string(),
                kid(decl, VK::DATA_TYPE).as_ref(),
            )?),
            _ => None,
        };
        // The arguments: `input a, b;` in the body, or `(input a, output b)` after the name.
        let mut formals = vec![];
        let listed = kid(decl, VK::PORT_LIST)
            .map(|l| kids(&l))
            .unwrap_or_default();
        let mut last: Option<VNode> = None;
        for d in listed
            .iter()
            .chain(kids(decl).iter())
            .filter(|c| matches!(c.kind(), VK::PORT | VK::PORT_DECL))
        {
            if d.kind() == VK::PORT_DECL || !toks(d).is_empty() || kid(d, VK::DATA_TYPE).is_some() {
                last = Some(d.clone());
            }
            let ty = last.as_ref().unwrap_or(d);
            let dir = ["output", "inout"]
                .into_iter()
                .find(|dir| has_tok(ty, dir))
                .unwrap_or("input");
            let names: Vec<VNode> = if d.kind() == VK::PORT {
                vec![d.clone()]
            } else {
                d.children()
                    .filter(|c| c.kind() == VK::DECLARATOR)
                    .collect()
            };
            for n in names {
                let formal = ident(&n)
                    .ok_or(())
                    .or_else(|()| verr(sc, &n, "an argument without a name"))?;
                formals.push((
                    dir,
                    local(self, &mut inner, formal, kid(ty, VK::DATA_TYPE).as_ref())?,
                ));
            }
        }
        if formals.len() != args.len() {
            return verr(
                sc,
                at,
                &format!(
                    "`{name}` takes {} arguments, {} are given",
                    formals.len(),
                    args.len()
                ),
            );
        }
        for d in decl.children() {
            self.vlocals(sc, &mut inner, &d)?;
        }
        for ((dir, formal), arg) in formals.iter().zip(args) {
            if *dir != "output" {
                let (aw, signed) = width(sc, arg)?;
                let m = aw.max(formal.w);
                let v = self.vev(sc, arg, m, signed)?;
                let v = self.vresize(v, m, formal.w, false);
                self.vset(*formal, v);
            }
        }
        for stmt in decl.children().filter(|c| !is_declaration(c)) {
            self.vstmt(&inner, &stmt)?;
        }
        for ((dir, formal), arg) in formals.iter().zip(args) {
            if *dir != "input" {
                let at = V::K(self.cx.k.nets[formal.net as usize].cur as i64);
                let aw = shape(sc, arg)?.1;
                let v = self.vresize(at, formal.w, aw, formal.signed);
                self.vstore(sc, arg, v, 0)?;
            }
        }
        Ok(result)
    }

    fn vassign(&mut self, sc: &Scope, lhs: &VNode, rhs: &VNode, how: u8) -> R<()> {
        let lw = match lhs.kind() {
            VK::CONCAT_EXPR => lhs
                .children()
                .try_fold(0, |sum, c| Ok::<u32, String>(sum + shape(sc, &c)?.1))?,
            _ => shape(sc, lhs)?.1,
        };
        let (rw, rs) = width(sc, rhs)?;
        let m = lw.max(rw);
        let v = self.vev(sc, rhs, m, rs)?;
        let v = self.vresize(v, m, lw, false);
        self.vstore(sc, lhs, v, how)
    }

    /// Suspends until one of the events of `@(...)`.
    fn vevent(&mut self, sc: &Scope, control: &VNode) -> R<()> {
        let (mut sens, mut edges) = (vec![], vec![]);
        for e in control.children().filter(|c| c.kind() == VK::EVENT_EXPR) {
            let Some(target) = e.children().next() else {
                continue;
            };
            let sel = self.vsel(sc, &target)?;
            let V::K(pos) = sel.pos else {
                return unsupported(sc, &e, "an event on a part chosen at run time");
            };
            let edge = has_tok(&e, "posedge") || has_tok(&e, "negedge");
            // An edge is that of the rightmost bit.
            let (at, len) = if edge {
                (pos as u32 + sel.w - 1, 1)
            } else {
                (pos as u32, sel.w * sel.sig.elems.max(1))
            };
            sens.push((sel.sig.net, at, len));
            if edge {
                edges.push((sel.sig.net, at, has_tok(&e, "posedge")));
            }
        }
        if sens.is_empty() {
            return unsupported(sc, control, "this event control");
        }
        self.wait(Some(sens), None, V::K(-1))?;
        self.cx.k.waits.last_mut().unwrap().edges = edges;
        Ok(())
    }

    fn vdelay(&mut self, sc: &Scope, delay: &VNode) -> R<()> {
        let unit = self.cx.k.vl_scale.0 as i64;
        let fs = match delay.children().next() {
            Some(e) => {
                let v = self.vint(sc, &e)?;
                self.ibin(Op::Mul, v, V::K(unit))
            }
            None => {
                let text = toks(delay)
                    .into_iter()
                    .find(|t| t != "#")
                    .unwrap_or_default();
                let v: f64 = text
                    .replace('_', "")
                    .parse()
                    .ok()
                    .ok_or(())
                    .or_else(|()| unsupported(sc, delay, "this delay"))?;
                V::K((v * unit as f64).round() as i64)
            }
        };
        self.wait(Some(vec![]), None, fs)
    }

    /// `$display` and `$write`.
    fn vdisplay(&mut self, sc: &Scope, n: &VNode, args: &[VNode]) -> R<()> {
        let text = |fx: &mut Self, t: &str| {
            let at = fx.vconst(t.as_bytes());
            fx.call(
                rt::rt_msg_str as *const () as usize,
                &[at, V::K(t.len() as i64)],
            );
        };
        let value = |fx: &mut Self, a: &VNode, kind: char, plain: bool| -> R<()> {
            if a.text().to_string().trim_start().starts_with('"') {
                text(fx, &unescape(&a.text().to_string()));
                return Ok(());
            }
            let (w, s) = width(sc, a)?;
            let v = fx.vev(sc, a, w, s)?;
            fx.call(
                rt::rt_vl_msg as *const () as usize,
                &[
                    V::K(kind as i64),
                    v,
                    V::K(w as i64),
                    V::K(s as i64),
                    V::K(plain as i64),
                ],
            );
            Ok(())
        };
        let mut rest = args.iter();
        while let Some(a) = rest.next() {
            if !a.text().to_string().trim_start().starts_with('"') {
                value(self, a, 'd', false)?;
                continue;
            }
            let format = unescape(&a.text().to_string());
            let (mut literal, mut chars) = (String::new(), format.chars());
            while let Some(c) = chars.next() {
                if c != '%' {
                    literal.push(c);
                    continue;
                }
                let mut spec = chars.next().unwrap_or('%');
                let plain = spec == '0';
                while spec.is_ascii_digit() {
                    spec = chars.next().unwrap_or('d');
                }
                match spec.to_ascii_lowercase() {
                    '%' => literal.push('%'),
                    'm' => literal.push_str(sc.path.trim_start_matches('/')),
                    kind @ ('d' | 'h' | 'x' | 'b' | 'o' | 't' | 's' | 'c') => {
                        text(self, &std::mem::take(&mut literal));
                        let Some(arg) = rest.next() else {
                            return verr(sc, n, "more formats than values");
                        };
                        value(self, arg, kind, plain)?;
                    }
                    other => return unsupported(sc, n, &format!("the format `%{other}`")),
                }
            }
            text(self, &literal);
        }
        self.call(rt::rt_vl_print as *const () as usize, &[]);
        Ok(())
    }

    fn vstmt(&mut self, sc: &Scope, n: &VNode) -> R<()> {
        let k = kids(n);
        match n.kind() {
            VK::NULL_STMT => Ok(()),
            VK::BLOCK_STMT => {
                let statements = k.iter().filter(|c| !is_declaration(c));
                if !k
                    .iter()
                    .any(|c| matches!(c.kind(), VK::DATA_DECL | VK::LOCAL_DECL))
                {
                    return statements.clone().try_for_each(|c| self.vstmt(sc, c));
                }
                let mut inner = Scope {
                    syms: sc.syms.clone(),
                    ports: vec![],
                    file: sc.file.clone(),
                    lines: sc.lines.clone(),
                    tree: sc.tree.clone(),
                    path: sc.path.clone(),
                };
                for d in &k {
                    self.vlocals(sc, &mut inner, d)?;
                }
                statements.clone().try_for_each(|c| self.vstmt(&inner, c))
            }
            VK::BLOCKING_ASSIGN | VK::NONBLOCKING_ASSIGN | VK::ASSIGN_EXPR if k.len() == 2 => {
                self.vassign(sc, &k[0], &k[1], (n.kind() == VK::NONBLOCKING_ASSIGN) as u8)
            }
            VK::IF_STMT if k.len() >= 2 => {
                let c = self.vcond(sc, &k[0])?;
                let (yes, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.branch(c, yes, no);
                self.b.switch_to_block(yes);
                self.vstmt(sc, &k[1])?;
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(no);
                if let Some(other) = k.get(2).and_then(|e| e.children().next()) {
                    self.vstmt(sc, &other)?;
                }
                self.jump_to_new(done);
                Ok(())
            }
            VK::CASE_STMT if !k.is_empty() => {
                let mode = ["case", "casez", "casex"]
                    .iter()
                    .position(|m| has_tok(n, m))
                    .unwrap_or(0) as i64;
                let items: Vec<&VNode> = k[1..]
                    .iter()
                    .filter(|c| c.kind() == VK::CASE_ITEM)
                    .collect();
                // Every expression of the case has the width of the widest.
                let mut m = width(sc, &k[0])?;
                for e in items.iter().flat_map(|i| {
                    kids(i)
                        .split_last()
                        .map(|(_, labels)| labels.to_vec())
                        .unwrap_or_default()
                }) {
                    let w = width(sc, &e)?;
                    m = (m.0.max(w.0), m.1 && w.1);
                }
                let sel = self.vev(sc, &k[0], m.0, m.1)?;
                let done = self.b.create_block();
                let mut default = None;
                for item in items {
                    let parts = kids(item);
                    let Some((body, labels)) = parts.split_last() else {
                        continue;
                    };
                    if labels.is_empty() {
                        default = Some(body.clone());
                        continue;
                    }
                    let (hit, next) = (self.b.create_block(), self.b.create_block());
                    for label in labels {
                        let v = self.vev(sc, label, m.0, m.1)?;
                        let eq = self.call(
                            rt::rt_vl_case as *const () as usize,
                            &[sel, v, V::K(m.0 as i64), V::K(mode)],
                        );
                        let more = self.b.create_block();
                        self.branch(eq, hit, more);
                        self.b.switch_to_block(more);
                    }
                    self.b.ins().jump(next, &[]);
                    self.b.switch_to_block(hit);
                    self.vstmt(sc, body)?;
                    self.b.ins().jump(done, &[]);
                    self.b.switch_to_block(next);
                }
                if let Some(body) = default {
                    self.vstmt(sc, &body)?;
                }
                self.jump_to_new(done);
                Ok(())
            }
            VK::FOR_STMT | VK::WHILE_STMT | VK::REPEAT_STMT | VK::FOREVER_STMT => {
                let (head, exit) = (self.b.create_block(), self.b.create_block());
                let (cond, step, body) = match (n.kind(), k.as_slice()) {
                    (VK::FOR_STMT, [init, cond, step, body]) => {
                        self.vstmt(sc, init)?;
                        (Some(cond), Some(step), body)
                    }
                    (VK::WHILE_STMT, [cond, body]) => (Some(cond), None, body),
                    (VK::FOREVER_STMT, [body]) => (None, None, body),
                    (VK::REPEAT_STMT, [count, body]) => {
                        // The count lives in memory: the body may suspend the process.
                        let left = V::K(self.cx.k.alloc(8) as i64);
                        let times = self.vint(sc, count)?;
                        self.store(left, 0, &Ty::Int(0), times);
                        self.jump_to_new(head);
                        let now = self.load_at(left, &Ty::Int(0));
                        let go = self.b.create_block();
                        let more = self.ibin(Op::Gt, now, V::K(0));
                        self.branch(more, go, exit);
                        self.b.switch_to_block(go);
                        let less = self.ibin(Op::Sub, now, V::K(1));
                        self.store(left, 0, &Ty::Int(0), less);
                        self.vstmt(sc, body)?;
                        self.b.ins().jump(head, &[]);
                        self.b.switch_to_block(exit);
                        return Ok(());
                    }
                    _ => return unsupported(sc, n, "this loop"),
                };
                self.jump_to_new(head);
                if let Some(cond) = cond {
                    let c = self.vcond(sc, cond)?;
                    let go = self.b.create_block();
                    self.branch(c, go, exit);
                    self.b.switch_to_block(go);
                }
                self.vstmt(sc, body)?;
                if let Some(step) = step {
                    self.vstmt(sc, step)?;
                }
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(exit);
                Ok(())
            }
            VK::TIMED_STMT if k.len() == 2 => {
                match k[0].kind() {
                    VK::DELAY => self.vdelay(sc, &k[0])?,
                    VK::EVENT_CONTROL if kid(&k[0], VK::EVENT_EXPR).is_none() => {
                        // shortcut: `@*` runs the statement, then waits on what it read: once more
                        // than Verilog at time 0, which changes nothing for combinational code.
                        let mark = self.reads.len();
                        self.vstmt(sc, &k[1])?;
                        let reads = self.reads.split_off(mark);
                        return self.wait(Some(reads), None, V::K(-1));
                    }
                    VK::EVENT_CONTROL => self.vevent(sc, &k[0])?,
                    _ => return unsupported(sc, n, "this timing control"),
                }
                self.vstmt(sc, &k[1])
            }
            VK::WAIT_STMT if !k.is_empty() => {
                let (check, wait, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.jump_to_new(check);
                let mark = self.reads.len();
                let c = self.vcond(sc, &k[0])?;
                let reads = self.reads.split_off(mark);
                self.branch(c, done, wait);
                self.b.switch_to_block(wait);
                self.wait(Some(reads), None, V::K(-1))?;
                self.b.ins().jump(check, &[]);
                self.b.switch_to_block(done);
                k.get(1).map_or(Ok(()), |body| self.vstmt(sc, body))
            }
            VK::EXPR_STMT if k.len() == 1 => {
                let call = &k[0];
                let name = call
                    .children()
                    .next()
                    .map(|h| h.text().to_string().trim().to_string())
                    .unwrap_or(call.text().to_string().trim().to_string());
                let args = kid(call, VK::ARG_LIST)
                    .map(|a| kids(&a))
                    .unwrap_or_default();
                match name.as_str() {
                    "$display" | "$write" | "$strobe" | "$info" | "$warning" | "$error" => {
                        self.vdisplay(sc, n, &args)
                    }
                    "$finish" | "$stop" | "$fatal" => {
                        self.call(rt::rt_finish as *const () as usize, &[]);
                        self.wait(Some(vec![]), None, V::K(-1))
                    }
                    // Every signal is in the waveform file that `vcd file` asks for.
                    "$dumpfile" | "$dumpvars" | "$timeformat" => Ok(()),
                    "$readmemh" | "$readmemb" => {
                        let [file, memory, range @ ..] = args.as_slice() else {
                            return verr(sc, n, &format!("`{name}` needs a file and a memory"));
                        };
                        if !file.text().to_string().trim_start().starts_with('"') {
                            // shortcut: parameters are integers, so a file name is a literal.
                            return unsupported(sc, file, "a file name that is not a literal");
                        }
                        let s = signal(sc, memory)?;
                        if s.elems == 0 {
                            return verr(sc, memory, "this is not a memory");
                        }
                        let k = &mut self.cx.k;
                        let drv = *self
                            .cx
                            .vl
                            .drv
                            .entry(s.net)
                            .or_insert_with(|| k.add_driver(s.net));
                        let (lo, hi) = (s.off as usize, (s.off + s.w * s.elems) as usize);
                        k.drivers[drv as usize].mask[lo..hi].fill(true);
                        k.mems.push(rt::Mem {
                            drv,
                            off: s.off,
                            w: s.w,
                            bounds: (s.aleft, s.aright),
                            file: unescape(&file.text().to_string()),
                            hex: name == "$readmemh",
                        });
                        let mem = V::K(k.mems.len() as i64 - 1);
                        // The first and last address, when given.
                        let mut ends = [V::K(i64::MIN); 2];
                        for (end, given) in ends.iter_mut().zip(range) {
                            *end = self.vint(sc, given)?;
                        }
                        self.call(
                            rt::rt_vl_readmem as *const () as usize,
                            &[mem, ends[0], ends[1]],
                        );
                        Ok(())
                    }
                    _ if let Some(Sym::Sub(decl)) = sc.syms.get(&name).cloned() => {
                        self.vcall(sc, n, &name, &decl, &args).map(|_| ())
                    }
                    _ => unsupported(sc, n, &format!("`{name}`")),
                }
            }
            _ => unsupported(sc, n, "this statement"),
        }
    }
}

/// The text of a file with the files it includes in place of each `` `include ``.
/// shortcut: an `` `include `` is one at the start of a line, even in a comment or where an
/// `` `ifdef `` is off; lex the file to find them when that bites.
fn splice(
    path: &std::path::Path,
    dirs: &[std::path::PathBuf],
    depth: u32,
    text: &mut String,
    lines: &mut Lines,
) -> R<()> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    let name: Rc<str> = path.display().to_string().into();
    for (i, line) in source.lines().enumerate() {
        let quoted = line.trim_start().strip_prefix("`include");
        let file = quoted
            .and_then(|r| r.trim_start().strip_prefix('"'))
            .and_then(|r| r.split_once('"'))
            .and_then(|(file, _)| {
                // Next to the including file first, then in the directories of +incdir+.
                let here = path.parent().map(|d| d.to_path_buf());
                let places = here.into_iter().chain(dirs.iter().cloned());
                places.map(|d| d.join(file)).find(|p| p.is_file())
            });
        match file {
            Some(file) if depth < 16 => splice(&file, dirs, depth + 1, text, lines)?,
            _ => {
                text.push_str(line);
                text.push('\n');
                lines.push((name.clone(), i as u32 + 1));
            }
        }
    }
    Ok(())
}

/// Parses a file as it is simulated: `options` are the `+incdir+` and `+define+` of `vlog`.
/// Gives the tree with its macros expanded, or the errors.
pub(super) fn read(
    path: &std::path::Path,
    options: &[String],
) -> Result<(VNode, Rc<Lines>), Vec<String>> {
    let (mut dirs, mut defines) = (vec![], vec![]);
    for o in options {
        if let Some(d) = o.strip_prefix("+incdir+") {
            dirs.extend(d.split('+').map(std::path::PathBuf::from));
        } else if let Some(d) = o.strip_prefix("+define+") {
            defines.extend(d.split('+').map(String::from));
        }
    }
    let (mut text, mut lines) = (String::new(), vec![]);
    splice(path, &dirs, 0, &mut text, &mut lines).map_err(|e| vec![e])?;
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("v");
    let standard =
        vfl_verilog_syntax::default_standard_for_extension(extension).unwrap_or_default();
    // What is still an `include here was not found.
    let missing = |_: &str| None;
    let parsed = vfl_verilog_syntax::parse_expanded(
        &text,
        &vfl_verilog_syntax::Options {
            standard,
            defines: &defines,
            include: Some(&missing),
            predefined: None,
        },
    );
    // Each line of the file is one line of the expanded text.
    let seen = parsed.expanded().map_or(text.as_str(), |e| e.text());
    let at = |offset: usize| {
        let line = seen[..offset.min(seen.len())].matches('\n').count();
        match lines.get(line) {
            Some((file, line)) => format!("{file}({line})"),
            None => format!("{}({})", path.display(), line + 1),
        }
    };
    let mut errors: Vec<String> = (parsed.errors().iter())
        .map(|e| format!("{}: {}", at(e.range.start().into()), e.message))
        .collect();
    errors.extend(parsed.missing_includes().iter().map(|(name, r)| {
        format!(
            "{}: cannot find the included file `{name}`",
            at(r.start().into())
        )
    }));
    match errors.is_empty() {
        true => Ok((parsed.expanded_syntax(), Rc::new(lines))),
        false => Err(errors),
    }
}

/// The names of the modules of a file.
pub(super) fn modules_of(root: &VNode) -> Vec<String> {
    let modules = root.descendants().filter(|n| n.kind() == VK::MODULE_DECL);
    modules.filter_map(|m| ident(&m)).collect()
}

/// Reads the modules of a file and its `timescale.
pub(super) fn load(cx: &mut Cx, path: &std::path::Path, options: &[String]) -> R<()> {
    let (root, lines) = read(path, options).map_err(|mut e| e.remove(0))?;
    let unit = |t: &str| -> Option<u64> {
        let t = t.trim();
        let digits = t.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let scale = [
            ("fs", 1),
            ("ps", 1_000),
            ("ns", 1_000_000),
            ("us", 1_000_000_000),
            ("ms", 1_000_000_000_000),
            ("s", 1_000_000_000_000_000),
        ];
        Some(
            digits.trim().parse::<u64>().ok()?
                * scale.iter().find(|(u, _)| *u == &t[digits.len()..])?.1,
        )
    };
    // shortcut: one `timescale for the whole design, the first one read; keep one per module when they differ.
    for d in root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| t.kind() == VK::DIRECTIVE)
    {
        if let (Some((u, p)), true) = (
            d.text().trim_start_matches("`timescale").split_once('/'),
            d.text().starts_with("`timescale") && cx.k.vl_scale.0 == 0,
        ) && let (Some(u), Some(p)) = (unit(u), unit(p))
        {
            cx.k.vl_scale = (u, p);
        }
    }
    for m in root.descendants().filter(|n| n.kind() == VK::MODULE_DECL) {
        if let Some(name) = ident(&m) {
            let file = path.display().to_string();
            cx.vl.modules.insert(name, (m, file, lines.clone()));
        }
    }
    Ok(())
}

fn new_signal(
    cx: &mut Cx,
    sc: &Scope,
    name: &str,
    (left, right): (i64, i64),
    (aleft, aright, elems): (i64, i64, u32),
    signed: bool,
    fill: u8,
) -> Sig {
    let w = span(left, right);
    let len = (w * elems.max(1)) as usize;
    let net = cx.k.add_net(len, true);
    // SAFETY: `cur` was just allocated with this length.
    unsafe { std::slice::from_raw_parts_mut(cx.k.nets[net as usize].cur, len) }.fill(fill);
    // shortcut: memories are not in the waveform file.
    if elems == 0 && !name.is_empty() {
        cx.k.add_probe(rt::Probe {
            name: format!("{}/{name}", sc.path),
            net,
            off: 0,
            len,
            kind: Kind::Logic,
        });
    }
    Sig {
        net,
        off: 0,
        w,
        left,
        right,
        signed,
        elems,
        aleft,
        aright,
    }
}

/// The type of a declaration or port: its range, whether it is signed, and whether it is a variable.
fn data_type(sc: &Scope, ty: Option<&VNode>) -> R<((i64, i64), bool, bool)> {
    let Some(ty) = ty else {
        return Ok(((0, 0), false, false));
    };
    let words = toks(ty);
    let integer = words.iter().any(|t| t == "integer" || t == "int");
    let range = if integer {
        (31, 0)
    } else {
        dimension(sc, kid(ty, VK::DIMENSION))?
    };
    if let Some(other) = words.iter().find(|t| {
        !matches!(
            t.as_str(),
            "wire" | "reg" | "logic" | "integer" | "int" | "signed" | "unsigned" | "tri" | "bit"
        )
    }) {
        return unsupported(sc, ty, &format!("the type `{other}`"));
    }
    let var = words
        .iter()
        .any(|t| matches!(t.as_str(), "reg" | "logic" | "integer" | "int" | "bit"));
    Ok((range, integer || words.iter().any(|t| t == "signed"), var))
}

/// Elaborates one instance of a module: `params` override its parameters, `conns` are the
/// signals its ports are connected to.
pub(super) fn instance(
    cx: &mut Cx,
    module: &str,
    path: String,
    params: &HashMap<String, i64>,
    conns: &HashMap<String, Sig>,
) -> R<()> {
    let (node, file, lines) = cx
        .vl
        .modules
        .get(module)
        .cloned()
        .ok_or_else(|| format!("no module `{module}`"))?;
    if cx.k.vl_scale.0 == 0 {
        cx.k.vl_scale = (rt::FS_PER_NS, rt::FS_PER_NS);
    }
    let mut sc = Scope {
        syms: HashMap::new(),
        ports: vec![],
        file,
        lines,
        tree: cx.vl.tree.clone(),
        path,
    };
    for p in kid(&node, VK::PARAM_PORT_LIST)
        .iter()
        .flat_map(|l| l.children())
        .filter(|c| c.kind() == VK::PARAM_DECL)
    {
        param(&mut sc, &p, params)?;
    }
    // A task or a function may be used before its declaration, and in a parameter.
    for sub in node
        .children()
        .filter(|c| matches!(c.kind(), VK::TASK_DECL | VK::FUNCTION_DECL))
    {
        if let Some(name) = ident(&sub) {
            sc.syms.insert(name, Sym::Sub(sub));
        }
    }
    // The parameters of the body come first too: `input [W-1:0] d;` may need them.
    for p in node.children().filter(|c| c.kind() == VK::PARAM_DECL) {
        param(&mut sc, &p, params)?;
    }
    // `module m (a, b); input a; output reg b;`: the direction of a port in the body, and
    // maybe `reg b;` on its own.
    let in_body = |name: &str, kinds: &[VK]| {
        node.children()
            .filter(|c| kinds.contains(&c.kind()))
            .find(|d| {
                d.children()
                    .any(|c| c.kind() == VK::DECLARATOR && ident(&c).as_deref() == Some(name))
            })
    };
    // A port without a direction or a type has those of the port before it.
    let mut last: Option<VNode> = None;
    for p in kid(&node, VK::PORT_LIST)
        .iter()
        .flat_map(|l| l.children())
        .filter(|c| c.kind() == VK::PORT)
    {
        let name = ident(&p)
            .ok_or(())
            .or_else(|()| verr(&sc, &p, "a port without a name"))?;
        if !toks(&p).is_empty() || kid(&p, VK::DATA_TYPE).is_some() {
            last = Some(p.clone());
        }
        let decl = match last.clone().or_else(|| in_body(&name, &[VK::PORT_DECL])) {
            Some(d)
                if ["input", "output", "inout"]
                    .iter()
                    .any(|dir| has_tok(&d, dir)) =>
            {
                d
            }
            _ => return verr(&sc, &p, &format!("the port `{name}` has no direction")),
        };
        let (mut range, mut signed, mut var) = data_type(&sc, kid(&decl, VK::DATA_TYPE).as_ref())?;
        if let Some(more) = in_body(&name, &[VK::NET_DECL, VK::DATA_DECL]) {
            let (r, s, v) = data_type(&sc, kid(&more, VK::DATA_TYPE).as_ref())?;
            (range, signed, var) = (if r == (0, 0) { range } else { r }, signed || s, var || v);
        }
        let sig = match conns.get(&name).or_else(|| conns.get(&name.to_lowercase())) {
            Some(c) if c.w == span(range.0, range.1) && c.elems == 0 => {
                if var && has_tok(&decl, "output") {
                    // `output reg`: the wire it is connected to starts as the variable does.
                    // SAFETY: the signal has `w` bytes at `off` of its net.
                    unsafe {
                        std::slice::from_raw_parts_mut(
                            cx.k.nets[c.net as usize].cur.add(c.off as usize),
                            c.w as usize,
                        )
                    }
                    .fill(X);
                }
                Sig {
                    left: range.0,
                    right: range.1,
                    signed,
                    ..*c
                }
            }
            // shortcut: no implicit resizing between a port and what it is connected to.
            Some(_) => {
                return verr(
                    &sc,
                    &p,
                    &format!("the port `{name}` and what it is connected to have different widths"),
                );
            }
            None => new_signal(
                cx,
                &sc,
                &name,
                range,
                (0, 0, 0),
                signed,
                if var { X } else { Z },
            ),
        };
        sc.ports.push(name.clone());
        sc.syms.insert(name, Sym::Sig(sig));
    }
    // Processes last: they may name what the instances below declare (`dut.ready`).
    let process = |i: &VNode| matches!(i.kind(), VK::PROCEDURE | VK::CONTINUOUS_ASSIGN);
    let (processes, others): (Vec<VNode>, Vec<VNode>) = node.children().partition(process);
    for i in others.iter().chain(&processes) {
        item(cx, &mut sc, i, params)?;
    }
    sc.tree.borrow_mut().insert(sc.path.clone(), sc.syms);
    Ok(())
}

/// Declares parameters: `given` overrides those that are not local.
fn param(sc: &mut Scope, decl: &VNode, given: &HashMap<String, i64>) -> R<()> {
    let local = has_tok(decl, "localparam");
    for d in decl.children().filter(|c| c.kind() == VK::DECLARATOR) {
        let name = ident(&d)
            .ok_or(())
            .or_else(|()| verr(sc, &d, "a parameter without a name"))?;
        // A parameter set from VHDL comes in lower case.
        let given = given.get(&name).or_else(|| given.get(&name.to_lowercase()));
        // shortcut: a parameter is a 64 bit integer whatever its type; keep its width when a design needs it.
        let value = match (
            given.filter(|_| !local),
            d.children().filter(|c| c.kind() != VK::NAME).last(),
        ) {
            (Some(v), _) => *v,
            (None, Some(default)) => konst(sc, &default)?,
            (None, None) => return verr(sc, &d, &format!("the parameter `{name}` has no value")),
        };
        sc.syms.insert(name, Sym::Param(value));
    }
    Ok(())
}

/// Elaborates one item of a module or of a generate block.
fn item(cx: &mut Cx, sc: &mut Scope, item: &VNode, params: &HashMap<String, i64>) -> R<()> {
    let none = HashMap::new();
    let k = kids(item);
    match item.kind() {
        VK::NAME
        | VK::PARAM_PORT_LIST
        | VK::PORT_LIST
        | VK::PORT_DECL
        | VK::END_LABEL
        | VK::GENVAR_DECL => {}
        VK::PARAM_DECL => param(sc, item, params)?,
        VK::TASK_DECL | VK::FUNCTION_DECL => {
            if let Some(name) = ident(item) {
                sc.syms.insert(name, Sym::Sub(item.clone()));
            }
        }
        // shortcut: what a generate block declares is declared in the module (in the iteration,
        // for a loop): no `block.name` from outside.
        VK::GENERATE_REGION | VK::GENERATE_BLOCK => {
            k.iter().try_for_each(|i| self::item(cx, sc, i, &none))?
        }
        VK::GENERATE_IF if k.len() >= 2 => {
            if konst(sc, &k[0])? != 0 {
                self::item(cx, sc, &k[1], &none)?;
            } else if let Some(other) = k.get(2).and_then(|e| e.children().next()) {
                self::item(cx, sc, &other, &none)?;
            }
        }
        VK::GENERATE_FOR if k.len() == 4 => {
            let (init, step) = (kids(&k[0]), kids(&k[2]));
            let (Some(var), 2, 2) = (init.first().and_then(ident), init.len(), step.len()) else {
                return unsupported(sc, item, "this generate loop");
            };
            let label = kid(&k[3], VK::END_LABEL).map_or("genblk".to_string(), |l| {
                l.text()
                    .to_string()
                    .trim_start_matches(':')
                    .trim()
                    .to_string()
            });
            let mut inner = Scope {
                syms: sc.syms.clone(),
                ports: sc.ports.clone(),
                file: sc.file.clone(),
                lines: sc.lines.clone(),
                tree: sc.tree.clone(),
                path: String::new(),
            };
            let mut i = konst(sc, &init[1])?;
            for round in 0.. {
                inner.syms.insert(var.clone(), Sym::Param(i));
                if konst(&inner, &k[1])? == 0 {
                    break;
                }
                if round > 1_000_000 {
                    return verr(sc, item, "this generate loop does not end");
                }
                inner.path = format!("{}/{label}[{i}]", sc.path);
                self::item(cx, &mut inner, &k[3], &none)?;
                // What an iteration declares ends with it.
                inner.syms = sc.syms.clone();
                inner.syms.insert(var.clone(), Sym::Param(i));
                i = konst(&inner, &step[1])?;
            }
        }
        VK::NET_DECL | VK::DATA_DECL => {
            let (range, signed, var) = data_type(sc, kid(item, VK::DATA_TYPE).as_ref())?;
            for d in item.children().filter(|c| c.kind() == VK::DECLARATOR) {
                let name = ident(&d)
                    .ok_or(())
                    .or_else(|()| verr(sc, &d, "a declaration without a name"))?;
                let array = match kid(&d, VK::DIMENSION) {
                    Some(dim) => {
                        let (l, r) = dimension(sc, Some(dim))?;
                        (l, r, span(l, r))
                    }
                    None => (0, 0, 0),
                };
                // `output q; reg q;`: the port is already there.
                let sig = match sc.syms.get(&name) {
                    Some(Sym::Sig(port)) if sc.ports.contains(&name) => *port,
                    _ => new_signal(cx, sc, &name, range, array, signed, if var { X } else { Z }),
                };
                sc.syms.insert(name.clone(), Sym::Sig(sig));
                let Some(init) = d
                    .children()
                    .filter(|c| !matches!(c.kind(), VK::NAME | VK::DIMENSION))
                    .last()
                else {
                    continue;
                };
                if var && !sc.file.ends_with(".sv") {
                    // In Verilog, the value is assigned at time 0, an event for every `always`.
                    let bits = bits_of(konst(sc, &init)? as i128, sig.w);
                    late(cx, sc, &format!("init__{name}"), 1, |fx| {
                        let v = fx.vconst(&bits);
                        fx.vset(sig, v);
                        Ok(())
                    })?;
                } else if var {
                    // In SystemVerilog, a variable starts with its value: no event at time 0.
                    let bits = bits_of(konst(sc, &init)? as i128, sig.w);
                    // SAFETY: the signal has `w` bytes at `off` of its net.
                    unsafe {
                        std::slice::from_raw_parts_mut(
                            cx.k.nets[sig.net as usize].cur.add(sig.off as usize),
                            sig.w as usize,
                        )
                    }
                    .copy_from_slice(&bits);
                } else {
                    let target = d
                        .children()
                        .next()
                        .ok_or("internal: declarator without a name")?;
                    continuous(cx, sc, &name, Lhs::Name(&target), &init)?;
                }
            }
        }
        VK::CONTINUOUS_ASSIGN => {
            for a in item.children().filter(|c| c.kind() == VK::ASSIGN_EXPR) {
                let (label, k) = (format!("assign__{}", place(sc, &a).1), kids(&a));
                if k.len() != 2 {
                    return unsupported(sc, &a, "this assignment");
                }
                continuous(cx, sc, &label, Lhs::Node(&k[0]), &k[1])?;
            }
        }
        VK::PROCEDURE => {
            let Some(body) = item.children().next() else {
                return Ok(());
            };
            let kind = toks(item)
                .into_iter()
                .find(|t| !t.starts_with("(*"))
                .unwrap_or_default();
            let label = format!("{kind}__{}", place(sc, item).1);
            let sc = &*sc;
            if kind == "initial" {
                return late(cx, sc, &label, 2, |fx| fx.vstmt(sc, &body));
            }
            let saved = std::mem::replace(&mut cx.path, sc.path.clone());
            let done = process(cx, &label, |fx, start| {
                match kind.as_str() {
                    "always" | "always_ff" | "always_comb" | "always_latch" => {
                        fx.jump_to_new(start);
                        fx.vstmt(sc, &body)?;
                        if matches!(kind.as_str(), "always_comb" | "always_latch") {
                            let reads = std::mem::take(&mut fx.reads);
                            fx.wait(Some(reads), None, V::K(-1))?;
                        } else if fx.resumes.is_empty() {
                            return verr(
                                sc,
                                item,
                                "an `always` without a delay or an event control never suspends",
                            );
                        }
                    }
                    _ => return unsupported(sc, item, &format!("`{kind}`")),
                }
                Ok(())
            });
            cx.path = saved;
            done?;
        }
        VK::INSTANTIATION => {
            // What is declared so far, for the instance to name it from below.
            let seen = sc.syms.clone();
            sc.tree.borrow_mut().insert(sc.path.clone(), seen);
            instantiate(cx, sc, item)?
        }
        other => return unsupported(sc, item, &format!("this module item ({other:?})")),
    }
    Ok(())
}

/// A process that runs `body` once, after the processes of a lower rank have started.
fn late(
    cx: &mut Cx,
    sc: &Scope,
    label: &str,
    rank: u8,
    body: impl FnOnce(&mut Fx) -> R<()>,
) -> R<()> {
    let saved = std::mem::replace(&mut cx.path, sc.path.clone());
    cx.k.late.insert(cx.k.procs.len() as u32, rank);
    let done = process(cx, label, |fx, start| {
        body(fx)?;
        fx.wait(Some(vec![]), None, V::K(-1))?;
        fx.jump_to_new(start);
        Ok(())
    });
    cx.path = saved;
    done
}

enum Lhs<'n> {
    Name(&'n VNode),
    Node(&'n VNode),
}

/// A continuous assignment: a process that assigns again when what it reads changes.
fn continuous(cx: &mut Cx, sc: &Scope, label: &str, lhs: Lhs, rhs: &VNode) -> R<()> {
    let saved = std::mem::replace(&mut cx.path, sc.path.clone());
    let done = process(cx, label, |fx, start| {
        fx.jump_to_new(start);
        match lhs {
            // The name of a declaration is the whole signal.
            Lhs::Name(name) => {
                let s = signal(sc, name)?;
                let (rw, rs) = width(sc, rhs)?;
                let m = s.w.max(rw);
                let v = fx.vev(sc, rhs, m, rs)?;
                let v = fx.vresize(v, m, s.w, false);
                let k = &mut fx.cx.k;
                let drv = *fx.drv.entry(s.net).or_insert_with(|| k.add_driver(s.net));
                k.drivers[drv as usize].mask[s.off as usize..(s.off + s.w) as usize].fill(true);
                fx.call(
                    rt::rt_vl_set as *const () as usize,
                    &[V::K(drv as i64), V::K(s.off as i64), v, V::K(s.w as i64)],
                );
            }
            Lhs::Node(lhs) => fx.vassign(sc, lhs, rhs, 2)?,
        }
        let reads = std::mem::take(&mut fx.reads);
        fx.wait(Some(reads), None, V::K(-1))
    });
    cx.k.procs.last_mut().unwrap().first = true;
    cx.path = saved;
    done
}

/// An instantiation: `mod #(.P(v)) name (.port(signal), ...);`.
fn instantiate(cx: &mut Cx, sc: &Scope, n: &VNode) -> R<()> {
    let module = n
        .children()
        .next()
        .and_then(|c| ident(&c))
        .ok_or(())
        .or_else(|()| verr(sc, n, "an instantiation without a module name"))?;
    // A module, or else an entity of VHDL: its name in lower case there.
    let entity = match cx.vl.modules.contains_key(&module) {
        true => None,
        false => match cx.find_entity(&module.to_lowercase()) {
            Some(entity) => Some(entity),
            None => return verr(sc, n, &format!("no module or entity `{module}`")),
        },
    };
    // The parameters and the ports of the module, in order, for what is given by position.
    // shortcut: an entity takes them by name only; read its interface for their order when needed.
    let decl = cx.vl.modules.get(&module).map(|m| m.0.clone());
    let decl = decl.unwrap_or_else(|| n.clone());
    let names = |n: &VNode| {
        n.children()
            .filter(|c| matches!(c.kind(), VK::DECLARATOR | VK::PORT))
            .filter_map(|d| ident(&d))
            .collect::<Vec<_>>()
    };
    let param_order: Vec<String> = kid(&decl, VK::PARAM_PORT_LIST)
        .iter()
        .flat_map(|l| l.children())
        .chain(decl.children())
        .filter(|c| c.kind() == VK::PARAM_DECL && !has_tok(c, "localparam"))
        .flat_map(|p| names(&p))
        .collect();
    let port_order = kid(&decl, VK::PORT_LIST)
        .map(|l| names(&l))
        .unwrap_or_default();
    let named = |list: &VNode, order: &[String]| -> R<Vec<(String, Option<VNode>)>> {
        let mut out = vec![];
        for (i, c) in list
            .children()
            .filter(|c| c.kind() == VK::CONNECTION)
            .enumerate()
        {
            if has_tok(&c, ".") {
                let name = ident(&c)
                    .ok_or(())
                    .or_else(|()| verr(sc, &c, "a connection without a name"))?;
                out.push((name, c.children().filter(|k| k.kind() != VK::NAME).last()));
            } else if let Some(name) = order.get(i) {
                out.push((name.clone(), c.children().next()));
            } else {
                return verr(
                    sc,
                    &c,
                    &format!("`{module}` has only {} of these", order.len()),
                );
            }
        }
        Ok(out)
    };
    let mut params = HashMap::new();
    for (name, value) in kid(n, VK::PARAM_VALUES)
        .map(|p| named(&p, &param_order))
        .transpose()?
        .unwrap_or_default()
    {
        if let Some(v) = value {
            params.insert(name, konst(sc, &v)?);
        }
    }
    for inst in n.children().filter(|c| c.kind() == VK::INSTANCE) {
        let name = ident(&inst)
            .ok_or(())
            .or_else(|()| verr(sc, &inst, "an instance without a name"))?;
        let mut conns = HashMap::new();
        for (port, actual) in named(&inst, &port_order)? {
            let Some(actual) = actual else { continue };
            // A signal, or a part of one known now, is the port itself; anything else is
            // computed into a net of its own.
            let direct = match shape(sc, &actual) {
                Ok((s, w)) if s.elems == 0 => {
                    match scratch(cx, |fx| Ok((fx.vsel(sc, &actual)?.pos, false))) {
                        Ok(V::K(pos)) => Some(Sig {
                            off: pos as u32,
                            w,
                            left: w as i64 - 1,
                            right: 0,
                            ..s
                        }),
                        _ => None,
                    }
                }
                _ => None,
            };
            let sig = match direct {
                Some(sig) => sig,
                None => {
                    let (w, signed) = width(sc, &actual)?;
                    let label = format!("{name}.{port}");
                    let sig = new_signal(cx, sc, &label, (w as i64 - 1, 0), (0, 0, 0), signed, Z);
                    let saved = std::mem::replace(&mut cx.path, sc.path.clone());
                    let done = process(cx, &label, |fx, start| {
                        fx.jump_to_new(start);
                        let v = fx.vev(sc, &actual, w, signed)?;
                        let k = &mut fx.cx.k;
                        let drv = *fx
                            .drv
                            .entry(sig.net)
                            .or_insert_with(|| k.add_driver(sig.net));
                        k.drivers[drv as usize].mask.fill(true);
                        fx.call(
                            rt::rt_vl_set as *const () as usize,
                            &[V::K(drv as i64), V::K(0), v, V::K(w as i64)],
                        );
                        let reads = std::mem::take(&mut fx.reads);
                        fx.wait(Some(reads), None, V::K(-1))
                    });
                    cx.k.procs.last_mut().unwrap().first = true;
                    cx.path = saved;
                    done?;
                    sig
                }
            };
            conns.insert(port, sig);
        }
        let path = format!("{}/{name}", sc.path);
        let Some(entity) = entity else {
            instance(cx, &module, path, &params, &conns)?;
            continue;
        };
        let arch = cx.find_arch(entity, None)?;
        let integer =
            |(name, v): (&String, &i64)| (name.to_lowercase(), Obj::Const(*v, Ty::Int(0)));
        let wire = |(name, s): (&String, &Sig)| (name.to_lowercase(), (s.net, s.off, s.w));
        let (generics, wires) = (
            params.iter().map(integer).collect(),
            conns.iter().map(wire).collect(),
        );
        super::instance(cx, entity, arch, path, generics, HashMap::new(), wires).map_err(|e| {
            format!(
                "{e}\n  instantiated at {}({})",
                place(sc, &inst).0,
                place(sc, &inst).1
            )
        })?;
    }
    Ok(())
}

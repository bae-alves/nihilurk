//! Three-point boundary coverage. A comparison `l < r` turns over where `l` meets `r`, so a suite
//! that pins it has seen `l - r` at -1, 0 and +1. `.min()`, `.max()`, `.clamp()` and
//! `(a..b).contains()` turn over the same way. Integers only: floats and the rest are left out when
//! the probe runs, since a syntax tree does not know the types.
use super::*;

/// One comparison. `kind` says what it is measured against: a named constant, a bare number, or
/// another variable.
struct Site {
    file: String,
    func: String,
    hash: u64,
    line: usize,
    text: String,
    kind: &'static str,
    consts: Vec<String>,
}

struct Finder<'s> {
    sites: &'s mut Vec<Site>,
    file: String,
    func: String,
    hash: u64,
    values: &'s Values,
}

fn squash(t: &impl ToTokens) -> String {
    t.to_token_stream().to_string().replace(' ', "")
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

/// Names written like constants. `u8::MAX` counts under its last part.
fn const_names(ts: TokenStream, out: &mut Vec<String>) {
    for t in ts {
        match t {
            TokenTree::Ident(i) => {
                let n = i.to_string();
                let shouting = n.len() > 1
                    && n.chars().any(|c| c.is_ascii_uppercase())
                    && !n.chars().any(|c| c.is_ascii_lowercase());
                if shouting && !out.contains(&n) {
                    out.push(n);
                }
            }
            TokenTree::Group(g) => const_names(g.stream(), out),
            _ => {}
        }
    }
}

fn is_number(e: &Expr) -> bool {
    match e {
        Expr::Lit(l) => matches!(l.lit, Lit::Int(_) | Lit::Float(_)),
        Expr::Paren(p) => is_number(&p.expr),
        Expr::Unary(u) => is_number(&u.expr),
        Expr::Cast(c) => is_number(&c.expr),
        Expr::Reference(r) => is_number(&r.expr),
        _ => false,
    }
}

impl Finder<'_> {
    fn site(&mut self, l: &Expr, r: &Expr, span: Span, op: &str) -> u32 {
        let mut names = vec![];
        const_names(l.to_token_stream(), &mut names);
        const_names(r.to_token_stream(), &mut names);
        let kind = match () {
            _ if !names.is_empty() => "constant",
            _ if is_number(l) || is_number(r) => "number",
            _ => "variable",
        };
        let consts = names
            .iter()
            .map(|n| format!("{n}={}", self.values.of(n, &self.file, &self.func)))
            .collect();
        self.sites.push(Site {
            file: self.file.clone(),
            func: self.func.clone(),
            hash: self.hash,
            line: ln(span),
            text: format!("{} {op} {}", squash(l), squash(r)),
            kind,
            consts,
        });
        self.sites.len() as u32 - 1
    }
}

impl VisitMut for Finder<'_> {
    fn visit_macro_mut(&mut self, _: &mut Macro) {}
    fn visit_item_mut(&mut self, _: &mut Item) {}
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        let new: Option<Expr> = match &*e {
            Expr::Binary(b)
                if matches!(
                    b.op,
                    BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_)
                ) =>
            {
                let op = &b.op;
                let id = self.site(&b.left, &b.right, op.span(), &squash(op));
                let (mut l, mut r) = ((*b.left).clone(), (*b.right).clone());
                self.visit_expr_mut(&mut l);
                self.visit_expr_mut(&mut r);
                Some(parse_quote!((match (&(#l), &(#r)) {
                    (__l, __r) => { ::dutrace::bound!(#id, __l, __r); *__l #op *__r }
                })))
            }
            Expr::MethodCall(m)
                if (m.method == "min" || m.method == "max") && m.args.len() == 1 =>
            {
                let name = &m.method;
                let id = self.site(&m.receiver, &m.args[0], name.span(), &name.to_string());
                let (mut l, mut r) = ((*m.receiver).clone(), m.args[0].clone());
                self.visit_expr_mut(&mut l);
                self.visit_expr_mut(&mut r);
                Some(parse_quote!((match (#l, #r) {
                    (__l, __r) => { ::dutrace::bound!(#id, &__l, &__r); __l.#name(__r) }
                })))
            }
            Expr::MethodCall(m) if m.method == "clamp" && m.args.len() == 2 => {
                let lo = self.site(&m.receiver, &m.args[0], m.method.span(), "clamp-low");
                let hi = self.site(&m.receiver, &m.args[1], m.method.span(), "clamp-high");
                let (mut x, mut a, mut b) =
                    ((*m.receiver).clone(), m.args[0].clone(), m.args[1].clone());
                self.visit_expr_mut(&mut x);
                self.visit_expr_mut(&mut a);
                self.visit_expr_mut(&mut b);
                Some(parse_quote!((match (#x, #a, #b) { (__x, __a, __b) => {
                    ::dutrace::bound!(#lo, &__x, &__a);
                    ::dutrace::bound!(#hi, &__x, &__b);
                    __x.clamp(__a, __b)
                } })))
            }
            Expr::MethodCall(m) if m.method == "contains" && m.args.len() == 1 => {
                self.range(&m.receiver, &m.args[0], m.method.span())
            }
            _ => None,
        };
        match new {
            Some(new) => *e = new,
            None => visit_mut::visit_expr_mut(self, e),
        }
    }
}

impl Finder<'_> {
    fn range(&mut self, on: &Expr, arg: &Expr, span: Span) -> Option<Expr> {
        let Expr::Paren(p) = on else { return None };
        let Expr::Range(r) = &*p.expr else {
            return None;
        };
        let (Some(a), Some(b)) = (&r.start, &r.end) else {
            return None;
        };
        let lo = self.site(arg, a, span, "range-start");
        let hi = self.site(arg, b, span, "range-end");
        let (mut a, mut b, mut x, limits) = ((**a).clone(), (**b).clone(), arg.clone(), &r.limits);
        self.visit_expr_mut(&mut a);
        self.visit_expr_mut(&mut b);
        self.visit_expr_mut(&mut x);
        Some(parse_quote!((match (#a, #b, #x) { (__a, __b, __x) => {
            ::dutrace::bound!(#lo, __x, &__a);
            ::dutrace::bound!(#hi, __x, &__b);
            (__a #limits __b).contains(__x)
        } })))
    }
}

/// What every constant in the tree is set to, as written: (file, function, name, value). Then
/// the names `use` gives them, each with the name it stands for.
#[derive(Default)]
struct Values(
    Vec<(String, String, String, String)>,
    HashMap<String, String>,
);

struct Consts<'v> {
    out: &'v mut Values,
    file: String,
    func: Vec<String>,
}
impl<'a> Visit<'a> for Consts<'_> {
    fn visit_item_fn(&mut self, f: &'a ItemFn) {
        self.func.push(f.sig.ident.to_string());
        visit::visit_item_fn(self, f);
        self.func.pop();
    }
    fn visit_impl_item_fn(&mut self, f: &'a ImplItemFn) {
        self.func.push(f.sig.ident.to_string());
        visit::visit_impl_item_fn(self, f);
        self.func.pop();
    }
    fn visit_use_rename(&mut self, u: &'a UseRename) {
        self.out.1.insert(u.rename.to_string(), u.ident.to_string());
    }
    fn visit_item_const(&mut self, c: &'a ItemConst) {
        self.out.0.push((
            self.file.clone(),
            self.func.join("::"),
            c.ident.to_string(),
            squash(&c.expr),
        ));
    }
}
impl Values {
    fn read(tree: &str) -> Self {
        let mut out = Self::default();
        let mut dirs = ["models", "engine", "strings"]
            .map(|c| format!("{tree}/{c}/src"))
            .to_vec();
        while let Some(d) = dirs.pop() {
            for f in std::fs::read_dir(d).unwrap().flatten() {
                let p = f.path().to_string_lossy().into_owned();
                if f.path().is_dir() {
                    dirs.push(p);
                } else if p.ends_with(".rs") {
                    let ast = parse_file(&std::fs::read_to_string(&p).unwrap()).unwrap();
                    let file = p[tree.len() + 1..].to_string();
                    let mut c = Consts {
                        out: &mut out,
                        file,
                        func: vec![],
                    };
                    c.visit_file(&ast);
                }
            }
        }
        out
    }
    /// The constant `name` as `func` sees it: its own first, then its file's, then anyone's.
    fn of(&self, name: &str, file: &str, func: &str) -> String {
        let short = func.rsplit("::").next().unwrap();
        let named = || self.0.iter().filter(|c| c.2 == name);
        named()
            .find(|c| c.0 == file && c.1 == short)
            .or_else(|| named().find(|c| c.0 == file && c.1.is_empty()))
            .or_else(|| named().find(|c| c.1.is_empty()))
            .map(|c| c.3.clone())
            .or_else(|| self.1.get(name).map(|old| self.of(old, file, func)))
            .unwrap_or("?".into())
    }
}

fn is_test(a: &[Attribute]) -> bool {
    a.iter().any(|a| {
        let s = a.to_token_stream().to_string();
        s.contains("cfg") && s.contains("test")
    })
}

fn func(at: &str, sig: &Signature, b: &mut Block, sites: &mut Vec<Site>, file: &str, v: &Values) {
    if sig.constness.is_some() {
        return;
    }
    let mut f = Finder {
        sites,
        file: file.to_string(),
        func: format!("{at}{}", sig.ident),
        hash: fnv(&squash(b)),
        values: v,
    };
    f.visit_block_mut(b);
}

fn item(
    i: &mut Item,
    only: &Option<HashSet<String>>,
    sites: &mut Vec<Site>,
    file: &str,
    v: &Values,
) {
    match i {
        Item::Fn(f) if !is_test(&f.attrs) => {
            if only
                .as_ref()
                .is_none_or(|o| o.contains(&f.sig.ident.to_string()))
            {
                func("", &f.sig.clone(), &mut f.block, sites, file, v);
            }
        }
        Item::Impl(im) if only.is_none() && !is_test(&im.attrs) => {
            let at = format!("{}::", squash(&im.self_ty));
            for x in &mut im.items {
                if let ImplItem::Fn(f) = x {
                    func(&at, &f.sig.clone(), &mut f.block, sites, file, v);
                }
            }
        }
        _ => {}
    }
}

pub fn instrument(tree: &str, st: &str, files: &[String]) {
    let values = Values::read(tree);
    let mut sites = vec![];
    for spec in files {
        let (file, only) = match spec.split_once('@') {
            Some((f, l)) => (f, Some(l.split('+').map(String::from).collect())),
            None => (spec.as_str(), None),
        };
        let path = format!("{tree}/{file}");
        let mut ast = parse_file(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for i in &mut ast.items {
            item(i, &only, &mut sites, file, &values);
        }
        std::fs::write(&path, ast.to_token_stream().to_string()).unwrap();
    }
    let mut s = String::new();
    for (id, x) in sites.iter().enumerate() {
        writeln!(
            s,
            "{id}\t{}\t{}\t{:016x}\t{}\t{}\t{}\t{}",
            x.file,
            x.func,
            x.hash,
            x.line,
            x.kind,
            x.text,
            x.consts.join(",")
        )
        .unwrap();
    }
    std::fs::write(st, s).unwrap();
}

fn load(st: &str) -> Vec<Site> {
    let kinds = ["constant", "number", "variable"];
    std::fs::read_to_string(st)
        .unwrap()
        .lines()
        .map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            Site {
                file: c[1].into(),
                func: c[2].into(),
                hash: u64::from_str_radix(c[3], 16).unwrap(),
                line: c[4].parse().unwrap(),
                kind: kinds.iter().find(|k| **k == c[5]).unwrap(),
                text: c[6].into(),
                consts: c[7]
                    .split(',')
                    .filter(|x| !x.is_empty())
                    .map(String::from)
                    .collect(),
            }
        })
        .collect()
}

/// `fn =hash | comparison | points | NAME=value,... -- reason`
struct Rule {
    line: String,
    func: String,
    hash: Option<u64>,
    text: String,
    points: Vec<i32>,
    consts: Vec<String>,
}

fn rules(path: &str) -> Vec<Rule> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let body = l.split(" -- ").next().unwrap();
            let c: Vec<&str> = body.split(" | ").map(str::trim).collect();
            let mut head = c[0].split_whitespace();
            Rule {
                line: l.to_string(),
                func: head.next().unwrap().into(),
                hash: head
                    .next()
                    .and_then(|h| u64::from_str_radix(h.trim_start_matches('='), 16).ok()),
                text: c[1].into(),
                points: c[2]
                    .split_whitespace()
                    .map(|p| p.parse().unwrap())
                    .collect(),
                consts: c
                    .get(3)
                    .map(|s| s.split(',').map(|x| x.trim().to_string()).collect())
                    .unwrap_or_default(),
            }
        })
        .collect()
}

fn name_of(c: &str) -> &str {
    c.split('=').next().unwrap()
}

/// Stamps each rule with its function's text and its constants' values as they are today.
pub fn pin(st: &str, tree: &str, path: &str) {
    let (sites, values) = (load(st), Values::read(tree));
    let mut out = String::new();
    for l in std::fs::read_to_string(path).unwrap().lines() {
        if l.starts_with('#') || l.trim().is_empty() {
            writeln!(out, "{l}").unwrap();
            continue;
        }
        let r = rules_of_line(l);
        let Some(s) = sites.iter().find(|s| s.func == r.func && s.text == r.text) else {
            println!("NO-SUCH-COMPARISON {l}");
            writeln!(out, "{l}").unwrap();
            continue;
        };
        let consts: Vec<String> = r
            .consts
            .iter()
            .map(|c| format!("{}={}", name_of(c), values.of(name_of(c), &s.file, &s.func)))
            .collect();
        let points: Vec<String> = r.points.iter().map(|p| format!("{p:+}")).collect();
        write!(
            out,
            "{} ={:016x} | {} | {}",
            r.func,
            s.hash,
            r.text,
            points.join(" ")
        )
        .unwrap();
        if !consts.is_empty() {
            write!(out, " | {}", consts.join(",")).unwrap();
        }
        writeln!(out, " -- {}", l.split_once(" -- ").map_or("", |x| x.1)).unwrap();
    }
    std::fs::write(path, out).unwrap();
}

fn rules_of_line(l: &str) -> Rule {
    let tmp = std::env::temp_dir().join(format!("dutool-{}", std::process::id()));
    std::fs::write(&tmp, l).unwrap();
    let r = rules(tmp.to_str().unwrap()).remove(0);
    let _ = std::fs::remove_file(tmp);
    r
}

pub fn report(st: &str, dir: &str, tree: &str, path: &str, verbose: bool, filt: Option<&str>) {
    let (sites, rules, values) = (load(st), rules(path), Values::read(tree));
    let mut seen: HashMap<usize, BTreeSet<i32>> = HashMap::new();
    for f in std::fs::read_dir(dir).unwrap().flatten() {
        for l in std::fs::read_to_string(f.path()).unwrap().lines() {
            let mut c = l.split('\t');
            if c.next() != Some("B") {
                continue;
            }
            let id = c.next().unwrap().parse().unwrap();
            seen.entry(id)
                .or_default()
                .insert(c.next().unwrap().parse().unwrap());
        }
    }
    let mut stale = BTreeSet::new();
    let mut total: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for kind in ["constant", "number", "variable"] {
        let mut shown = false;
        for (id, s) in sites.iter().enumerate().filter(|(_, s)| s.kind == kind) {
            // Never an integer: the probe ran and told us so.
            let Some(got) = seen.get(&id).filter(|g| !g.contains(&NOT_INT)) else {
                if !seen.contains_key(&id) {
                    println!("NEVER-RUN {}:{} {} `{}`", s.file, s.line, s.func, s.text);
                }
                continue;
            };
            let mut ruled = BTreeSet::new();
            for r in rules
                .iter()
                .filter(|r| r.func == s.func && r.text == s.text)
            {
                let moved = r.hash != Some(s.hash)
                    || r.consts.iter().any(|c| {
                        *c != format!("{}={}", name_of(c), values.of(name_of(c), &s.file, &s.func))
                    });
                if moved {
                    stale.insert(format!("STALE-RULE {}", r.line));
                    continue;
                }
                for p in &r.points {
                    if got.contains(p) {
                        stale.insert(format!("FALSE-RULE {p:+} was seen: {}", r.line));
                    }
                    ruled.insert(*p);
                }
            }
            let points: Vec<i32> = [-1, 0, 1]
                .into_iter()
                .filter(|p| !ruled.contains(p))
                .collect();
            let missing: Vec<String> = points
                .iter()
                .filter(|p| !got.contains(p))
                .map(|p| format!("{p:+}"))
                .collect();
            let t = total.entry(kind).or_default();
            t.0 += points.len() - missing.len();
            t.1 += points.len();
            let wanted = filt.is_none_or(|f| s.func.contains(f) || s.file.contains(f));
            if wanted && (verbose || !missing.is_empty()) {
                if !shown {
                    println!("\nagainst a {kind}:");
                    shown = true;
                }
                let consts = match s.consts.is_empty() {
                    true => String::new(),
                    false => format!("  [{}]", s.consts.join(", ")),
                };
                let state = match missing.is_empty() {
                    true => "ok".into(),
                    false => format!("missing {}", missing.join(" ")),
                };
                println!(
                    "  {}:{} {} `{}`{consts} {state}",
                    s.file, s.line, s.func, s.text
                );
            }
        }
    }
    for r in &rules {
        if !sites.iter().any(|s| s.func == r.func && s.text == r.text) {
            stale.insert(format!("STALE-RULE {}", r.line));
        }
    }
    println!();
    for s in &stale {
        println!("{s}");
    }
    for (kind, (hit, all)) in total {
        println!("{kind:>9}: {hit}/{all} points");
    }
}
const NOT_INT: i32 = 9;

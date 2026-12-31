//! dutool instrument <tree> <static.tsv> file...   rewrites files in place, writes the static model
//! dutool pin <static.tsv> <rules>             stamps each rule with its function's graph
//! dutool report <static.tsv> <tracedir> <rules> [-v] [filter]
//! dutool bounds-{instrument,pin,report}       the same three for comparisons: see bounds.rs
mod bounds;
use proc_macro2::{Span, TokenStream, TokenTree};
use quote::{quote, ToTokens};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::visit_mut::VisitMut;
use syn::*;

type Fr = Vec<usize>;
#[derive(Default, Clone)]
struct Node {
    line: usize,
    uses: BTreeSet<u16>,
    defs: BTreeSet<u16>,
    succ: BTreeSet<usize>,
    tag: String,
}
struct Loop {
    label: Option<String>,
    is_loop: bool,
    breaks: Fr,
    conts: Fr,
}
struct F {
    id: u32,
    name: String,
    nodes: Vec<Node>,
    vars: Vec<String>,
    env: Vec<HashMap<String, u16>>,
    loops: Vec<Loop>,
    closures: usize,
}
struct Cx {
    file: String,
    next: u32,
    done: Vec<F>,
    stack: Vec<F>,
    prefix: Vec<String>,
}

fn ln(s: Span) -> usize {
    s.start().line
}
struct Binds(Vec<String>);
impl<'a> Visit<'a> for Binds {
    fn visit_pat_ident(&mut self, p: &'a PatIdent) {
        let n = p.ident.to_string();
        if !n.chars().next().unwrap().is_uppercase() {
            self.0.push(n);
        }
        visit::visit_pat_ident(self, p);
    }
    fn visit_expr(&mut self, _: &'a Expr) {}
}
fn binds(p: &Pat) -> Vec<String> {
    let mut b = Binds(vec![]);
    b.visit_pat(p);
    b.0
}
fn toks(ts: TokenStream, out: &mut Vec<String>) {
    let mut dot = false;
    for t in ts {
        match t {
            TokenTree::Ident(i) => {
                if !dot {
                    out.push(i.to_string());
                }
                dot = false
            }
            TokenTree::Group(g) => {
                toks(g.stream(), out);
                dot = false
            }
            TokenTree::Punct(p) => dot = p.as_char() == '.' && !dot,
            TokenTree::Literal(l) => {
                dot = false;
                let s = l.to_string();
                if s.starts_with('"') {
                    let mut rest = s.as_str();
                    while let Some(i) = rest.find('{') {
                        rest = &rest[i + 1..];
                        let id: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !id.is_empty() {
                            out.push(id);
                        }
                    }
                }
            }
        }
    }
}
struct Uses<'e> {
    env: &'e [HashMap<String, u16>],
    out: BTreeSet<u16>,
}
impl Uses<'_> {
    fn name(&mut self, n: &str) {
        if let Some(v) = self.env.iter().rev().find_map(|s| s.get(n)) {
            self.out.insert(*v);
        }
    }
    fn block_all(&mut self, _: &Block) {}
}
fn is_andor(e: &Expr) -> bool {
    matches!(e, Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)))
}
impl<'a> Visit<'a> for Uses<'_> {
    fn visit_expr(&mut self, e: &'a Expr) {
        if is_andor(e) {
            return;
        }
        match e {
            Expr::Path(p) if p.path.segments.len() == 1 && p.qself.is_none() => {
                self.name(&p.path.segments[0].ident.to_string())
            }
            Expr::If(_) | Expr::While(_) | Expr::Loop(_) => {}
            Expr::Block(b) => self.block_all(&b.block),
            Expr::Unsafe(b) => self.block_all(&b.block),
            Expr::Match(m) => self.visit_expr(&m.expr),
            Expr::ForLoop(f) => self.visit_expr(&f.expr),
            Expr::Closure(c) => {
                let mut own = vec![];
                for p in &c.inputs {
                    own.extend(binds(p));
                }
                let mut v = vec![];
                toks(c.body.to_token_stream(), &mut v);
                for n in v {
                    if !own.contains(&n) {
                        self.name(&n);
                    }
                }
            }
            Expr::Assign(a) => {
                if !matches!(&*a.left, Expr::Path(_)) {
                    self.visit_expr(&a.left);
                }
                self.visit_expr(&a.right)
            }
            _ => visit::visit_expr(self, e),
        }
    }
    fn visit_macro(&mut self, m: &'a Macro) {
        let mut v = vec![];
        toks(m.tokens.clone(), &mut v);
        for n in v {
            self.name(&n);
        }
    }
    fn visit_item(&mut self, _: &'a Item) {}
}
fn assign_root(e: &Expr) -> Option<&Expr> {
    match e {
        Expr::Assign(a) => Some(&a.left),
        Expr::Binary(b)
            if matches!(
                b.op,
                BinOp::AddAssign(_)
                    | BinOp::SubAssign(_)
                    | BinOp::MulAssign(_)
                    | BinOp::DivAssign(_)
                    | BinOp::RemAssign(_)
                    | BinOp::BitXorAssign(_)
                    | BinOp::BitAndAssign(_)
                    | BinOp::BitOrAssign(_)
                    | BinOp::ShlAssign(_)
                    | BinOp::ShrAssign(_)
            ) =>
        {
            Some(&b.left)
        }
        _ => None,
    }
}
fn root_names(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Path(p) if p.path.segments.len() == 1 => {
            out.push(p.path.segments[0].ident.to_string())
        }
        Expr::Field(f) => root_names(&f.base, out),
        Expr::Index(f) => root_names(&f.expr, out),
        Expr::Unary(f) => root_names(&f.expr, out),
        Expr::Paren(f) => root_names(&f.expr, out),
        Expr::Tuple(t) => t.elems.iter().for_each(|e| root_names(e, out)),
        _ => {}
    }
}
fn lits(s: &BTreeSet<u16>) -> TokenStream {
    let v = s.iter();
    quote!(&[#(#v),*])
}

struct Rec<'c> {
    cx: &'c mut Cx,
    fr: Fr,
}
impl VisitMut for Rec<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        let fr = std::mem::take(&mut self.fr);
        self.fr = self.cx.ex(e, fr);
    }
    fn visit_macro_mut(&mut self, _: &mut Macro) {}
}
impl Cx {
    fn f(&mut self) -> &mut F {
        self.stack.last_mut().unwrap()
    }
    fn var(&mut self, n: &str) -> u16 {
        let f = self.f();
        let id = f.vars.len() as u16;
        f.vars.push(n.to_string());
        f.env.last_mut().unwrap().insert(n.to_string(), id);
        id
    }
    fn uses(&mut self, e: &Expr) -> BTreeSet<u16> {
        let mut u = Uses {
            env: &self.f().env,
            out: BTreeSet::new(),
        };
        u.visit_expr(e);
        u.out
    }
    fn node(
        &mut self,
        fr: &mut Fr,
        line: usize,
        uses: BTreeSet<u16>,
        defs: BTreeSet<u16>,
        tag: &str,
    ) -> (usize, TokenStream) {
        let f = self.f();
        let id = f.nodes.len();
        f.nodes.push(Node {
            line,
            uses: uses.clone(),
            defs: defs.clone(),
            succ: BTreeSet::new(),
            tag: tag.into(),
        });
        for p in fr.iter() {
            f.nodes[*p].succ.insert(id);
        }
        *fr = vec![id];
        let (n, u, d) = (id as u16, lits(&uses), lits(&defs));
        (id, quote!((#n, #u, #d)))
    }
    fn probe(
        &mut self,
        fr: &mut Fr,
        line: usize,
        uses: BTreeSet<u16>,
        defs: BTreeSet<u16>,
        tag: &str,
    ) -> Stmt {
        let (_, a) = self.node(fr, line, uses, defs, tag);
        parse_quote!(::dutrace::hit #a;)
    }
    fn cprobe(
        &mut self,
        fr: &mut Fr,
        line: usize,
        uses: BTreeSet<u16>,
        defs: BTreeSet<u16>,
        tag: &str,
    ) -> (usize, Expr) {
        let (i, a) = self.node(fr, line, uses, defs, tag);
        (i, parse_quote!(::dutrace::c #a))
    }
    fn bind(&mut self, ps: Vec<String>) -> BTreeSet<u16> {
        ps.iter().map(|n| self.var(n)).collect()
    }
    fn push(&mut self) {
        self.f().env.push(HashMap::new());
    }
    fn pop(&mut self) {
        self.f().env.pop();
    }
    /// returns (first node, true frontier, false frontier); `pend` carries let-defs to the next evaluated thing
    fn cond(&mut self, e: &mut Expr, mut fr: Fr, pend: &mut BTreeSet<u16>) -> (usize, Fr, Fr) {
        if let Expr::Binary(b) = e {
            if matches!(b.op, BinOp::And(_)) {
                let (h, t, mut fa) = self.cond(&mut b.left, fr, pend);
                let (_, t2, f2) = self.cond(&mut b.right, t, pend);
                fa.extend(f2);
                return (h, t2, fa);
            }
            if matches!(b.op, BinOp::Or(_)) {
                let (h, mut t, fa) = self.cond(&mut b.left, fr, pend);
                let (_, t2, f2) = self.cond(&mut b.right, fa, pend);
                t.extend(t2);
                for s in [&mut b.left, &mut b.right] {
                    let i = (**s).clone();
                    **s = parse_quote!((#i));
                }
                return (h, t, f2);
            }
        }
        if let Expr::Paren(p) = e {
            let mut i = &*p.expr;
            while let Expr::Paren(q) = i {
                i = &q.expr
            }
            if is_andor(i) || matches!(i, Expr::Unary(u) if matches!(u.op, UnOp::Not(_))) {
                return self.cond(&mut p.expr, fr, pend);
            }
        }
        if let Expr::Unary(u) = e {
            if matches!(u.op, UnOp::Not(_)) {
                let mut i = &*u.expr;
                while let Expr::Paren(q) = i {
                    i = &q.expr
                }
                if is_andor(i) {
                    let (h, t, f) = self.cond(&mut u.expr, fr, pend);
                    return (h, f, t);
                }
            }
        }
        let line = ln(e.span());
        let mut pre: Vec<Expr> = vec![];
        let mut head = None;
        if !pend.is_empty() {
            let d = std::mem::take(pend);
            let (i, p) = self.cprobe(&mut fr, line, BTreeSet::new(), d, "bind");
            head = Some(i);
            pre.push(p);
        }
        let u = self.uses(e);
        let (i, p) = self.cprobe(&mut fr, line, u, BTreeSet::new(), "if");
        let head = head.unwrap_or(i);
        pre.push(p);
        if let Expr::Let(l) = e {
            fr = self.ex(&mut l.expr, fr);
            *pend = {
                let b = binds(&l.pat);
                self.bind(b)
            };
            let mut acc = pre.remove(0);
            for p in pre {
                acc = Expr::Verbatim(quote!(#acc && #p));
            }
            let l2 = l.clone();
            *e = Expr::Verbatim(quote!(#acc && #l2));
        } else {
            fr = self.ex(e, fr);
            let mut acc = pre.remove(0);
            for p in pre {
                acc = Expr::Verbatim(quote!(#acc && #p));
            }
            let l2 = e.clone();
            *e = Expr::Verbatim(quote!(#acc && #l2));
        }
        (head, fr.clone(), fr)
    }
    fn entry_block(
        &mut self,
        b: &mut Block,
        mut fr: Fr,
        defs: BTreeSet<u16>,
        tag: &str,
    ) -> (usize, Fr) {
        let line = ln(b.span());
        let p = self.probe(&mut fr, line, BTreeSet::new(), defs, tag);
        let id = fr[0];
        let fr = self.block(b, fr);
        b.stmts.insert(0, p);
        (id, fr)
    }
    fn as_block(e: &mut Expr) -> &mut Block {
        if !matches!(e, Expr::Block(b) if b.label.is_none()) {
            let i = e.clone();
            let sp = i.span();
            let mut b: ExprBlock = parse_quote!({ #i });
            b.block.brace_token = token::Brace(sp);
            *e = Expr::Block(b);
        }
        match e {
            Expr::Block(b) => &mut b.block,
            _ => unreachable!(),
        }
    }
    fn ex(&mut self, e: &mut Expr, mut fr: Fr) -> Fr {
        if is_andor(e) {
            let mut p = BTreeSet::new();
            let (_, mut t, f) = self.cond(e, fr, &mut p);
            t.extend(f);
            let i = e.clone();
            *e = parse_quote!((#i));
            t.sort();
            t.dedup();
            return t;
        }
        match e {
            Expr::If(i) => {
                self.push();
                let mut pend = BTreeSet::new();
                let (_, t, f) = self.cond(&mut i.cond, fr, &mut pend);
                let (_, mut o) = self.entry_block(&mut i.then_branch, t, pend, "then");
                self.pop();
                match &mut i.else_branch {
                    Some((_, e)) if matches!(**e, Expr::If(_)) => o.extend(self.ex(e, f)),
                    Some((_, e)) => {
                        let b = Self::as_block(e);
                        self.push();
                        o.extend(self.entry_block(b, f, BTreeSet::new(), "else").1);
                        self.pop();
                    }
                    None => o.extend(f),
                }
                o
            }
            Expr::Match(m) => {
                fr = self.ex(&mut m.expr, fr);
                let mut out = vec![];
                let mut ent = fr;
                for a in &mut m.arms {
                    self.push();
                    let b = binds(&a.pat);
                    let mut d = self.bind(b);
                    let mut inf = ent.clone();
                    if let Some((_, g)) = &mut a.guard {
                        let (_, t, f) = self.cond(g, ent.clone(), &mut d);
                        inf = t;
                        ent.extend(f);
                        d = BTreeSet::new();
                    }
                    let line = ln(a.pat.span());
                    let bl = Self::as_block(&mut a.body);
                    let (id, o) = self.entry_block(bl, inf, d, "arm");
                    self.f().nodes[id].line = line;
                    out.extend(o);
                    a.comma = Some(Default::default());
                    self.pop();
                }
                out
            }
            Expr::While(w) => {
                let label = w.label.as_ref().map(|l| l.name.ident.to_string());
                self.f().loops.push(Loop {
                    label,
                    is_loop: true,
                    breaks: vec![],
                    conts: vec![],
                });
                self.push();
                let mut pend = BTreeSet::new();
                let (h, t, mut f) = self.cond(&mut w.cond, fr, &mut pend);
                let (_, mut o) = self.entry_block(&mut w.body, t, pend, "body");
                self.pop();
                let l = self.f().loops.pop().unwrap();
                o.extend(l.conts);
                for n in o {
                    self.f().nodes[n].succ.insert(h);
                }
                f.extend(l.breaks);
                f
            }
            Expr::ForLoop(w) => {
                fr = self.ex(&mut w.expr, fr);
                let label = w.label.as_ref().map(|l| l.name.ident.to_string());
                self.f().loops.push(Loop {
                    label,
                    is_loop: true,
                    breaks: vec![],
                    conts: vec![],
                });
                self.push();
                let b = binds(&w.pat);
                let d = self.bind(b);
                let (h, mut o) = self.entry_block(&mut w.body, fr.clone(), d, "body");
                self.pop();
                let l = self.f().loops.pop().unwrap();
                o.extend(l.conts);
                for n in &o {
                    self.f().nodes[*n].succ.insert(h);
                }
                o.extend(fr);
                o.extend(l.breaks);
                o
            }
            Expr::Loop(w) => {
                let label = w.label.as_ref().map(|l| l.name.ident.to_string());
                self.f().loops.push(Loop {
                    label,
                    is_loop: true,
                    breaks: vec![],
                    conts: vec![],
                });
                self.push();
                let (h, mut o) = self.entry_block(&mut w.body, fr, BTreeSet::new(), "body");
                self.pop();
                let l = self.f().loops.pop().unwrap();
                o.extend(l.conts);
                for n in o {
                    self.f().nodes[n].succ.insert(h);
                }
                l.breaks
            }
            Expr::Block(b) => {
                let lab = b.label.as_ref().map(|l| l.name.ident.to_string());
                let has = lab.is_some();
                if has {
                    self.f().loops.push(Loop {
                        label: lab,
                        is_loop: false,
                        breaks: vec![],
                        conts: vec![],
                    });
                }
                self.push();
                fr = self.block(&mut b.block, fr);
                self.pop();
                if has {
                    fr.extend(self.f().loops.pop().unwrap().breaks);
                }
                fr
            }
            Expr::Unsafe(b) => {
                self.push();
                fr = self.block(&mut b.block, fr);
                self.pop();
                fr
            }
            Expr::Return(r) => {
                if let Some(e) = &mut r.expr {
                    self.ex(e, fr);
                }
                vec![]
            }
            Expr::Break(r) => {
                if let Some(e) = &mut r.expr {
                    fr = self.ex(e, fr);
                }
                let lab = r.label.as_ref().map(|l| l.ident.to_string());
                let l = self
                    .f()
                    .loops
                    .iter_mut()
                    .rev()
                    .find(|l| {
                        if lab.is_some() {
                            l.label == lab
                        } else {
                            l.is_loop
                        }
                    })
                    .unwrap();
                l.breaks.extend(fr);
                vec![]
            }
            Expr::Continue(r) => {
                let lab = r.label.as_ref().map(|l| l.ident.to_string());
                let l = self
                    .f()
                    .loops
                    .iter_mut()
                    .rev()
                    .find(|l| {
                        if lab.is_some() {
                            l.label == lab
                        } else {
                            l.is_loop
                        }
                    })
                    .unwrap();
                l.conts.extend(fr);
                vec![]
            }
            Expr::Closure(c) => {
                let mut own = vec![];
                for p in &c.inputs {
                    own.extend(binds(p));
                }
                let mut v = vec![];
                toks(c.body.to_token_stream(), &mut v);
                let cap: BTreeSet<String> = v
                    .into_iter()
                    .filter(|n| !own.contains(n) && self.f().env.iter().any(|s| s.contains_key(n)))
                    .collect();
                let f = self.f();
                f.closures += 1;
                let name = format!("{}::{{closure#{}}}", f.name, f.closures);
                let line = ln(c.span());
                self.open(name);
                let mut all: Vec<String> = cap.into_iter().collect();
                all.extend(own);
                let b = Self::as_block(&mut c.body);
                self.body(b, all, line);
                fr
            }
            Expr::Macro(_) => fr,
            _ => {
                let mut r = Rec { cx: self, fr };
                visit_mut::visit_expr_mut(&mut r, e);
                r.fr
            }
        }
    }
    fn block(&mut self, b: &mut Block, mut fr: Fr) -> Fr {
        let old = std::mem::take(&mut b.stmts);
        let mut out: Vec<Stmt> = vec![];
        for mut s in old {
            let line = ln(s.span());
            match &mut s {
                Stmt::Local(l) => {
                    let mut els = None;
                    if let Some(i) = &mut l.init {
                        let u = self.uses(&i.expr);
                        if !u.is_empty() {
                            out.push(self.probe(&mut fr, line, u, BTreeSet::new(), ""));
                        }
                        fr = self.ex(&mut i.expr, fr);
                        if let Some((_, d)) = &mut i.diverge {
                            let bl = Self::as_block(d);
                            self.push();
                            els = Some(
                                self.entry_block(bl, fr.clone(), BTreeSet::new(), "let-else")
                                    .1,
                            );
                            self.pop();
                        }
                    }
                    let _ = els;
                    let has = l.init.is_some();
                    let b = binds(&l.pat);
                    let d = self.bind(b);
                    out.push(s);
                    if has {
                        out.push(self.probe(&mut fr, line, BTreeSet::new(), d, "let"));
                    }
                }
                Stmt::Item(i) => {
                    let mut p = std::mem::take(&mut self.prefix);
                    p.push(self.f().name.clone());
                    std::mem::swap(&mut self.prefix, &mut p);
                    self.item(i);
                    self.prefix = p;
                    self.prefix.pop();
                    out.push(s);
                }
                Stmt::Macro(m) => {
                    let mut u = Uses {
                        env: &self.f().env,
                        out: BTreeSet::new(),
                    };
                    u.visit_macro(&m.mac);
                    let u = u.out;
                    if !u.is_empty() {
                        out.push(self.probe(&mut fr, line, u, BTreeSet::new(), ""));
                    }
                    out.push(s);
                }
                Stmt::Expr(e, semi) => {
                    let mut u = self.uses(e);
                    if let Some(l) = assign_root(e) {
                        let mut r = vec![];
                        root_names(l, &mut r);
                        let env = &self.f().env;
                        let d: BTreeSet<u16> = r
                            .iter()
                            .filter_map(|n| env.iter().rev().find_map(|s| s.get(n)).copied())
                            .collect();
                        if matches!(e, Expr::Binary(_)) {
                            u.extend(&d);
                        }
                        if !u.is_empty() {
                            out.push(self.probe(&mut fr, line, u, BTreeSet::new(), ""));
                        }
                        fr = self.ex(e, fr);
                        *semi = Some(Default::default());
                        out.push(s);
                        if !d.is_empty() {
                            out.push(self.probe(&mut fr, line, BTreeSet::new(), d, "set"));
                        }
                        continue;
                    }
                    if !u.is_empty() {
                        out.push(self.probe(&mut fr, line, u, BTreeSet::new(), ""));
                    }
                    fr = self.ex(e, fr);
                    out.push(s);
                }
            }
        }
        b.stmts = out;
        fr
    }
    fn open(&mut self, name: String) {
        let id = self.next;
        self.next += 1;
        self.stack.push(F {
            id,
            name,
            nodes: vec![],
            vars: vec![],
            env: vec![HashMap::new()],
            loops: vec![],
            closures: 0,
        });
    }
    fn body(&mut self, b: &mut Block, params: Vec<String>, line: usize) {
        let d = self.bind(params);
        let mut fr = vec![];
        let p = self.probe(&mut fr, line, BTreeSet::new(), d, "fn");
        self.block(b, fr);
        let id = self.f().id;
        b.stmts.insert(0, p);
        b.stmts
            .insert(0, parse_quote!(let __g = ::dutrace::enter(#id);));
        let f = self.stack.pop().unwrap();
        self.done.push(f);
    }
    fn func(&mut self, sig: &Signature, b: &mut Block) {
        if sig.constness.is_some() {
            return;
        }
        let mut ps = vec![];
        for i in &sig.inputs {
            match i {
                FnArg::Receiver(_) => ps.push("self".into()),
                FnArg::Typed(t) => ps.extend(binds(&t.pat)),
            }
        }
        let mut n = self.prefix.clone();
        n.push(sig.ident.to_string());
        self.open(n.join("::"));
        self.body(b, ps, ln(sig.ident.span()));
    }
    fn item(&mut self, i: &mut Item) {
        let test = |a: &[Attribute]| {
            a.iter().any(|a| {
                let s = a.to_token_stream().to_string();
                s.contains("cfg") && s.contains("test")
            })
        };
        match i {
            Item::Fn(f) if !test(&f.attrs) => self.func(&f.sig.clone(), &mut f.block),
            Item::Impl(im) if !test(&im.attrs) => {
                self.prefix
                    .push(im.self_ty.to_token_stream().to_string().replace(' ', ""));
                for x in &mut im.items {
                    if let ImplItem::Fn(f) = x {
                        if !test(&f.attrs) {
                            self.func(&f.sig.clone(), &mut f.block);
                        }
                    }
                }
                self.prefix.pop();
            }
            Item::Mod(m) if !test(&m.attrs) => {
                if let Some((_, c)) = &mut m.content {
                    for x in c {
                        self.item(x);
                    }
                }
            }
            _ => {}
        }
    }
}
fn instrument(tree: &str, st: &str, files: &[String]) {
    let mut s = String::new();
    let mut next = 0;
    for spec in files {
        let (f, only) = match spec.split_once('@') {
            Some((f, l)) => (
                f.to_string(),
                Some(l.split('+').map(String::from).collect::<HashSet<_>>()),
            ),
            None => (spec.clone(), None),
        };
        let path = format!("{tree}/{f}");
        let src = std::fs::read_to_string(&path).unwrap();
        let mut ast = parse_file(&src).unwrap();
        let mut cx = Cx {
            file: f.clone(),
            next,
            done: vec![],
            stack: vec![],
            prefix: vec![],
        };
        for i in &mut ast.items {
            if let (Some(o), Item::Fn(g)) = (&only, &*i) {
                if !o.contains(&g.sig.ident.to_string()) {
                    continue;
                }
            }
            if only.is_some() && !matches!(i, Item::Fn(_)) {
                continue;
            }
            cx.item(i);
        }
        next = cx.next;
        for g in &cx.done {
            writeln!(
                s,
                "F\t{}\t{}\t{}\t{}",
                g.id,
                cx.file,
                g.name,
                g.vars.join(",")
            )
            .unwrap();
            for (i, n) in g.nodes.iter().enumerate() {
                let j = |v: Vec<String>| v.join(",");
                writeln!(
                    s,
                    "N\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    g.id,
                    i,
                    n.line,
                    n.tag,
                    j(n.uses.iter().map(|x| x.to_string()).collect()),
                    j(n.defs.iter().map(|x| x.to_string()).collect()),
                    j(n.succ.iter().map(|x| x.to_string()).collect())
                )
                .unwrap();
            }
        }
        std::fs::write(&path, ast.to_token_stream().to_string()).unwrap();
    }
    std::fs::write(st, s).unwrap();
}
const CAP: usize = 3_000_000;
#[derive(Default)]
struct Rules {
    pins: Vec<u64>,
    sub: Vec<Vec<Vec<usize>>>,
    excl: Vec<(usize, usize, bool)>,
    edge: HashSet<(usize, usize)>,
    dead: HashSet<usize>,
    pairs: bool,
    dead_pair: HashSet<(String, usize, usize)>,
}
impl Rules {
    fn bad(&self, p: &[usize]) -> bool {
        if p.iter().any(|n| self.dead.contains(n))
            || p.windows(2).any(|w| self.edge.contains(&(w[0], w[1])))
        {
            return true;
        }
        if self.sub.iter().any(|q| {
            let mut i = 0;
            q.iter().all(|c| {
                while i + c.len() <= p.len() {
                    if p[i..i + c.len()] == c[..] {
                        i += c.len() - 1;
                        if c.len() == 1 {
                            i += 1;
                        }
                        return true;
                    }
                    i += 1;
                }
                false
            })
        }) {
            return true;
        }
        self.excl.iter().any(|&(a, b, across)| {
            let mut on = false;
            for (i, &n) in p.iter().enumerate() {
                if i > 0 && n <= p[i - 1] && !across {
                    on = false;
                }
                if on && n == b {
                    return true;
                }
                if n == a {
                    on = true;
                }
            }
            false
        })
    }
}
fn walk(
    n: &[Node],
    v: u16,
    p: &mut Vec<usize>,
    on: &mut Vec<bool>,
    out: &mut Vec<Vec<usize>>,
    budget: &mut usize,
    r: &Rules,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    let cur = *p.last().unwrap();
    for &s in &n[cur].succ {
        if on[s] && s != p[0] {
            continue;
        }
        p.push(s);
        if !r.bad(p) {
            if n[s].uses.contains(&v) {
                out.push(p.clone());
            }
            if s != p[0] && !n[s].defs.contains(&v) {
                on[s] = true;
                walk(n, v, p, on, out, budget, r);
                on[s] = false;
            }
        }
        p.pop();
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "instrument" => instrument(&a[2], &a[3], &a[4..]),
        "pin" => pin(&a[2], &a[3]),
        "bounds-instrument" => bounds::instrument(&a[2], &a[3], &a[4..]),
        "bounds-pin" => bounds::pin(&a[2], &a[3], &a[4]),
        "bounds-report" => bounds::report(
            &a[2],
            &a[3],
            &a[4],
            &a[5],
            a.iter().any(|x| x == "-v"),
            a[6..].iter().find(|x| *x != "-v").map(|s| s.as_str()),
        ),
        _ => report(
            &a[2],
            &a[3],
            &a[4],
            a.iter().any(|x| x == "-v"),
            a[5..].iter().find(|x| *x != "-v").map(|s| s.as_str()),
        ),
    }
}
/// report <static> <traces> <rules>
type Graphs = BTreeMap<u32, (String, String, Vec<String>, Vec<Node>)>;
fn set(s: &str) -> Vec<usize> {
    s.split(',')
        .filter(|x| !x.is_empty())
        .map(|x| x.parse().unwrap())
        .collect()
}
fn load(st: &str) -> Graphs {
    let mut fs = Graphs::new();
    for l in std::fs::read_to_string(st).unwrap().lines() {
        let c: Vec<&str> = l.split('\t').collect();
        let id = c[1].parse().unwrap();
        if c[0] == "F" {
            fs.insert(
                id,
                (
                    c[2].into(),
                    c[3].into(),
                    c[4].split(',').map(|s| s.into()).collect(),
                    vec![],
                ),
            );
        } else {
            fs.get_mut(&id).unwrap().3.push(Node {
                line: c[3].parse().unwrap(),
                tag: c[4].into(),
                uses: set(c[5]).iter().map(|x| *x as u16).collect(),
                defs: set(c[6]).iter().map(|x| *x as u16).collect(),
                succ: set(c[7]).into_iter().collect(),
            });
        }
    }
    fs
}
/// A hash of a function's graph, blind to line numbers.
fn print_of(vars: &[String], nodes: &[Node]) -> u64 {
    let mut text = vars.join(",");
    for n in nodes {
        write!(text, "|{}{:?}{:?}{:?}", n.tag, n.uses, n.defs, n.succ).unwrap();
    }
    text.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}
fn pin(st: &str, rules: &str) {
    let prints: HashMap<String, u64> = load(st)
        .into_values()
        .map(|(_, name, vars, nodes)| (name, print_of(&vars, &nodes)))
        .collect();
    let text = std::fs::read_to_string(rules).unwrap();
    let out: Vec<String> = text
        .lines()
        .map(|l| {
            let Some((name, rest)) = l.split_once(' ').filter(|_| !l.starts_with('#')) else {
                return l.to_string();
            };
            let Some(p) = prints.get(name) else {
                println!("NO-SUCH-FUNCTION {name}");
                return l.to_string();
            };
            let rest = rest
                .split_once(' ')
                .filter(|(t, _)| t.starts_with('='))
                .map_or(rest, |(_, r)| r);
            format!("{name} ={p:016x} {rest}")
        })
        .collect();
    std::fs::write(rules, out.join("\n") + "\n").unwrap();
}
fn report(st: &str, dir: &str, rules: &str, verbose: bool, filt: Option<&str>) {
    let fs = load(st);
    let mut rl: HashMap<String, Rules> = HashMap::new();
    for l in std::fs::read_to_string(rules).unwrap_or_default().lines() {
        if l.trim().is_empty() || l.starts_with('#') {
            continue;
        }
        let mut c = l.split_whitespace();
        let r = rl.entry(c.next().unwrap().into()).or_default();
        for t in c.take_while(|t| *t != "--") {
            let n = |s: &str| s.parse::<usize>().unwrap();
            if t == "pairs" {
                r.pairs = true
            } else if let Some(h) = t.strip_prefix('=') {
                r.pins.push(u64::from_str_radix(h, 16).unwrap())
            } else if t.contains('~') || t.matches('>').count() > 1 {
                r.sub.push(
                    t.split('~')
                        .map(|c| c.split('>').map(|x| n(x)).collect())
                        .collect(),
                )
            } else if let Some((a, b)) = t.split_once("!!") {
                r.excl.push((n(a), n(b), true))
            } else if let Some((a, b)) = t.split_once('!') {
                r.excl.push((n(a), n(b), false))
            } else if let Some((a, b)) = t.split_once('>') {
                r.edge.insert((n(a), n(b)));
            } else if let Some(a) = t.strip_prefix('*') {
                r.dead.insert(n(a));
            } else {
                let q: Vec<&str> = t.split(':').collect();
                r.dead_pair.insert((q[0].into(), n(q[1]), n(q[2])));
            }
        }
    }
    let mut hit: HashMap<u32, HashSet<(u16, Vec<usize>)>> = HashMap::new();
    for e in std::fs::read_dir(dir).unwrap() {
        for l in std::fs::read_to_string(e.unwrap().path()).unwrap().lines() {
            let c: Vec<&str> = l.split('\t').collect();
            if c.len() < 3 {
                continue;
            }
            hit.entry(c[0].parse().unwrap())
                .or_default()
                .insert((c[1].parse().unwrap(), set(c[2])));
        }
    }
    let none = Rules::default();
    let empty = HashSet::new();
    let mut per: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut used = HashSet::new();
    for (id, (file, name, vars, nodes)) in &fs {
        if filt.is_some_and(|f| !format!("{file}:{name}:").contains(f)) {
            continue;
        }
        let short = name.clone();
        if rl.contains_key(&short) {
            used.insert(short.clone());
        }
        let r = rl.get(&short).unwrap_or(&none);
        let pairs_only = Rules {
            pairs: r.pairs,
            ..Rules::default()
        };
        let now = print_of(vars, nodes);
        let stale = r.pins.iter().any(|p| *p != now);
        if stale {
            println!("STALE-RULE {name}: its graph changed, so its rules are ignored");
        }
        let r = if stale { &pairs_only } else { r };
        let hits = hit.get(id).unwrap_or(&empty);
        let (mut tot, mut cov) = (0, 0);
        let mut miss: BTreeMap<Vec<usize>, Vec<String>> = BTreeMap::new();
        let mut capped = false;
        for (v, p) in hits {
            if r.bad(p) {
                println!(
                    "RULE-FALSIFIED {name} {} {p:?}",
                    if *v == u16::MAX {
                        "EDGE"
                    } else {
                        &vars[*v as usize]
                    }
                );
            }
        }
        let hp: HashSet<(u16, usize, usize)> = if r.pairs {
            hits.iter()
                .filter(|h| h.0 != u16::MAX)
                .map(|(v, p)| (*v, p[0], *p.last().unwrap()))
                .collect()
        } else {
            HashSet::new()
        };
        let mut stat: HashSet<(u16, Vec<usize>)> = HashSet::new();
        for (i, n) in nodes.iter().enumerate() {
            for s in &n.succ {
                let p = vec![i, *s];
                if r.bad(&p) {
                    continue;
                }
                tot += 1;
                if hits.contains(&(u16::MAX, p.clone())) {
                    cov += 1
                } else {
                    miss.entry(p).or_default().push("EDGE".into());
                }
            }
            for &v in &n.defs {
                if r.pairs {
                    let mut seen = vec![false; nodes.len()];
                    let mut q: Vec<usize> = n.succ.iter().copied().collect();
                    while let Some(x) = q.pop() {
                        if seen[x] || r.dead.contains(&x) {
                            continue;
                        }
                        seen[x] = true;
                        if nodes[x].uses.contains(&v) {
                            let dp = r.dead_pair.contains(&(vars[v as usize].clone(), i, x));
                            let h = hp.contains(&(v, i, x));
                            if dp && h {
                                println!("RULE-FALSIFIED {name} {} {i}->{x}", vars[v as usize]);
                            }
                            if !dp {
                                tot += 1;
                                if h {
                                    cov += 1
                                } else {
                                    miss.entry(vec![i, x])
                                        .or_default()
                                        .push(vars[v as usize].clone());
                                }
                            }
                        }
                        if !nodes[x].defs.contains(&v) {
                            q.extend(nodes[x].succ.iter().copied());
                        }
                    }
                    continue;
                }
                let mut out = vec![];
                let mut on = vec![false; nodes.len()];
                on[i] = true;
                let mut bud = CAP;
                walk(nodes, v, &mut vec![i], &mut on, &mut out, &mut bud, r);
                capped |= bud == 0;
                for p in out {
                    tot += 1;
                    if hits.contains(&(v, p.clone())) {
                        cov += 1
                    } else {
                        miss.entry(p.clone())
                            .or_default()
                            .push(vars[v as usize].clone());
                    }
                    stat.insert((v, p));
                }
            }
        }
        if !capped && !r.pairs {
            for (v, p) in hits.iter().filter(|h| h.0 != u16::MAX) {
                if !stat.contains(&(*v, p.clone())) && !r.bad(p) {
                    println!("MODEL-MISMATCH {name} {} {p:?}", vars[*v as usize]);
                }
            }
        }
        let e = per.entry(file.clone()).or_default();
        e.0 += cov;
        e.1 += tot;
        if cov < tot || capped {
            println!(
                "{:>5}/{:<5} {file}:{} {name}{}{}",
                cov,
                tot,
                nodes[0].line,
                if r.pairs { " (pairs)" } else { "" },
                if capped { " CAPPED" } else { "" }
            );
        }
        if verbose {
            let keys: Vec<_> = miss.keys().cloned().collect();
            for (p, vs) in &miss {
                if !r.pairs
                    && keys
                        .iter()
                        .any(|q| q.len() > p.len() && q.windows(p.len()).any(|w| w == &p[..]))
                {
                    continue;
                }
                let d: Vec<String> = p
                    .iter()
                    .map(|i| format!("{i}@{}{}", nodes[*i].line, nodes[*i].tag))
                    .collect();
                println!("        {} : {}", vs.join(","), d.join(" "));
            }
        }
    }
    for k in rl.keys() {
        if filt.is_none() && !used.contains(k) {
            println!("UNUSED-RULE {k}");
        }
    }
    let (mut a, mut b) = (0, 0);
    for (f, (c, t)) in &per {
        println!(
            "== {f}: {c}/{t} {:.1}%",
            100.0 * *c as f64 / (*t).max(1) as f64
        );
        a += c;
        b += t;
    }
    println!("== all: {a}/{b}");
}

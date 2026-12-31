use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

const NO: usize = usize::MAX;
/// `seq` keeps only the last KEEP nodes: a simple path is never longer than the function has nodes.
struct Frame {
    f: u32,
    seq: Vec<u16>,
    base: usize,
    last: Vec<usize>,
    barrier: usize,
    vars: Vec<usize>,
}
const KEEP: usize = 512;
#[derive(Default)]
struct Fx(u64);
impl std::hash::Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {}
    fn write_u64(&mut self, x: u64) {
        self.0 = x
    }
}
type Seen = HashSet<u64, std::hash::BuildHasherDefault<Fx>>;
thread_local! {
    static STACK: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static POOL: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static SEEN: RefCell<Seen> = RefCell::new(Seen::default());
    static _C: Cell<u8> = const { Cell::new(0) };
}
fn out() -> Option<&'static Mutex<std::fs::File>> {
    static O: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    O.get_or_init(|| {
        let p = std::env::var("DUTRACE_OUT").ok()?;
        let p = format!("{p}/{}.txt", std::process::id());
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}
pub struct G;
pub fn enter(f: u32) -> G {
    let _ = STACK.try_with(|s| {
        let mut fr = POOL.with(|p| p.borrow_mut().pop()).unwrap_or(Frame {
            f,
            seq: vec![],
            base: 0,
            last: vec![],
            barrier: 0,
            vars: vec![],
        });
        fr.f = f;
        fr.seq.clear();
        fr.base = 0;
        fr.last.clear();
        fr.barrier = 0;
        fr.vars.clear();
        s.borrow_mut().push(fr)
    });
    G
}
impl Drop for G {
    fn drop(&mut self) {
        let _ = STACK.try_with(|s| {
            if let Some(f) = s.borrow_mut().pop() {
                let _ = POOL.try_with(|p| p.borrow_mut().push(f));
            }
        });
    }
}
fn get(v: &[usize], i: u16) -> usize {
    v.get(i as usize).copied().unwrap_or(NO)
}
fn put(v: &mut Vec<usize>, i: u16, x: usize) {
    if v.len() <= i as usize {
        v.resize(i as usize + 1, NO);
    }
    v[i as usize] = x;
}
pub fn hit(n: u16, uses: &[u16], defs: &[u16]) {
    let _ = STACK.try_with(|s| {
        let mut s = s.borrow_mut();
        let Some(fr) = s.last_mut() else { return };
        if fr.seq.len() >= 4 * KEEP {
            let cut = fr.seq.len() - KEEP;
            fr.seq.drain(..cut);
            fr.base += cut;
        }
        let i = fr.base + fr.seq.len();
        let prior = get(&fr.last, n);
        if let Some(&p) = fr.seq.last() {
            emit(fr.f, u16::MAX, &[p, n]);
        }
        fr.seq.push(n);
        for u in uses {
            let st = get(&fr.vars, *u);
            if st == NO || st < fr.base {
                continue;
            }
            if st >= fr.barrier && (prior == NO || st >= prior) {
                emit(fr.f, *u, &fr.seq[st - fr.base..]);
            }
        }
        for d in defs {
            put(&mut fr.vars, *d, i);
        }
        if prior != NO {
            fr.barrier = fr.barrier.max(prior + 1);
        }
        put(&mut fr.last, n, i);
    });
}
pub fn c(n: u16, uses: &[u16], defs: &[u16]) -> bool {
    hit(n, uses, defs);
    true
}
fn emit(f: u32, v: u16, p: &[u16]) {
    let mut h = (f as u64) << 16 | v as u64;
    for x in p {
        h = (h.rotate_left(5) ^ (*x as u64 + 1)).wrapping_mul(0x517cc1b727220a95);
    }
    h ^= h >> 29;
    if !SEEN.try_with(|s| s.borrow_mut().insert(h)).unwrap_or(false) {
        return;
    }
    let Some(o) = out() else { return };
    let line = format!(
        "{f}\t{v}\t{}\n",
        p.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let _ = o
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .write_all(line.as_bytes());
}

/// Both sides of a comparison, held to one type.
pub struct Pair<'a, T>(pub &'a T, pub &'a T);
pub trait Int {
    fn wide(&self) -> i128;
}
macro_rules! ints {($($t:ty)*) => {$(impl Int for $t {
    fn wide(&self) -> i128 {
        *self as i128
    }
})*}}
ints!(i8 i16 i32 i64 i128 isize u8 u16 u32 u64 usize);
impl<T: Int> Int for &T {
    fn wide(&self) -> i128 {
        (**self).wide()
    }
}
/// Picked for integers, because it needs one reference fewer than [`ViaAny`].
pub trait ViaInt {
    fn see(&self, id: u32);
}
impl<T: Int> ViaInt for Pair<'_, T> {
    fn see(&self, id: u32) {
        let gap = self.0.wide() - self.1.wide();
        point(id, if gap.abs() <= 1 { gap as i32 } else { 2 });
    }
}
pub trait ViaAny {
    fn see(&self, id: u32);
}
impl<T> ViaAny for &Pair<'_, T> {
    fn see(&self, id: u32) {
        point(id, 9);
    }
}
#[macro_export]
macro_rules! bound {
    ($id:expr, $l:expr, $r:expr) => {{
        #[allow(unused_imports)]
        use $crate::{ViaAny, ViaInt};
        (&$crate::Pair($l, $r)).see($id)
    }};
}
/// Writes down that comparison `id` was seen `gap` apart: -1, 0 or +1, 2 for farther, 9 for no integer.
fn point(id: u32, gap: i32) {
    static SEEN: Mutex<Option<HashSet<(u32, i32)>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.get_or_insert_with(HashSet::new).insert((id, gap)) {
        return;
    }
    if let Some(o) = out() {
        let _ = o
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_all(format!("B\t{id}\t{gap}\n").as_bytes());
    }
}

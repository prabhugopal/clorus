//! What the runtime costs for the operations compiled Clorus code makes
//! most: arithmetic on boxed numbers, vector conj, map assoc and keyword
//! literals. Each loop calls the same `extern "C"` runtime functions the
//! code generator emits calls to, with the same retain/release pattern.
//!
//!     cargo run --release -p clorus-runtime --example core_costs
//!
//! See docs/design/PERFORMANCE.md for the results and what to change.
use clorus_runtime::arithmetic::*;
use clorus_runtime::keyword::*;
use clorus_runtime::map::*;
use clorus_runtime::value::*;
use clorus_runtime::vector::*;
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn per_op_ns(t: Instant, n: usize) -> f64 {
    t.elapsed().as_secs_f64() * 1e9 / n as f64
}

fn main() {
    let n = 1_000_000;

    // 1. A spring stepped a million times: v -= k*x*dt; x += v*dt (4 float ops a step).
    let t = Instant::now();
    let (mut x, mut v) = (0.05f64, 0.0f64);
    for _ in 0..n {
        v -= 100.0 * x * 0.0001;
        x += v * 0.0001;
    }
    let plain = ms(t);
    std::hint::black_box(x);

    let t = Instant::now();
    let kb = Value::double(100.0);
    let dtb = Value::double(0.0001);
    let mut xb = Value::double(0.05);
    let mut vb = Value::double(0.0);
    for _ in 0..n {
        let a = unsafe { clorus_mul(kb, xb) };
        let b = unsafe { clorus_mul(a, dtb) };
        let nv = unsafe { clorus_sub(vb, b) };
        unsafe { clorus_release(a) };
        unsafe { clorus_release(b) };
        unsafe { clorus_release(vb) };
        vb = nv;
        let c = unsafe { clorus_mul(vb, dtb) };
        let nx = unsafe { clorus_add(xb, c) };
        unsafe { clorus_release(c) };
        unsafe { clorus_release(xb) };
        xb = nx;
    }
    let boxed = ms(t);
    let same = unsafe { ((*xb).as_double() - x).abs() < 1e-12 };

    // 2. conj a million numbers onto a vector (and Vec::push for scale).
    let t = Instant::now();
    let mut vec = clorus_vector_empty();
    for i in 0..n as i64 {
        let e = Value::long(i);
        let next = unsafe { clorus_vector_conj(vec, e) };
        unsafe { clorus_release(e) };
        unsafe { clorus_release(vec) };
        vec = next;
    }
    let conj = ms(t);
    let t = Instant::now();
    let mut plain_vec = Vec::new();
    for i in 0..n {
        plain_vec.push(i);
    }
    std::hint::black_box(&plain_vec);
    let push = ms(t);

    // 3. assoc 100,000 keys into a map.
    let t = Instant::now();
    let mut m = clorus_map_empty();
    for i in 0..100_000 {
        let k = Value::long(i);
        let next = unsafe { clorus_map_assoc(m, k, k) };
        unsafe { clorus_release(k) };
        unsafe { clorus_release(m) };
        m = next;
    }
    let assoc = ms(t);

    // 4. A keyword literal evaluated a million times (codegen calls clorus_keyword each time).
    let name = std::ffi::CString::new("pos").unwrap();
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(unsafe { clorus_keyword(name.as_ptr()) });
    }
    let kw = ms(t);

    // 5. The pieces of one boxed operation.
    let parts = 4_000_000;
    let t = Instant::now();
    for i in 0..parts {
        let v = Value::double(i as f64);
        unsafe { clorus_release(v) };
    }
    let alloc = per_op_ns(t, parts);
    let t = Instant::now();
    for i in 0..parts {
        let b = Box::new([i as u64, 0, 0]);
        std::hint::black_box(&b);
    }
    let plain_box = per_op_ns(t, parts);
    let one = Value::double(1.5);
    let t = Instant::now();
    for _ in 0..parts {
        unsafe { clorus_retain(one) };
        unsafe { clorus_release(one) };
    }
    let rc = per_op_ns(t, parts);

    println!("spring, 1M steps   plain f64 {plain:.1} ms   boxed {boxed:.0} ms   ({:.0}x, same answer: {same})", boxed / plain);
    println!("vector conj, 1M    {conj:.0} ms   (Vec::push {push:.1} ms)");
    println!("map assoc, 100k    {assoc:.0} ms");
    println!("keyword literal 1M {kw:.0} ms");
    println!("per op             alloc+release a double {alloc:.0} ns   plain Box {plain_box:.0} ns   retain+release {rc:.0} ns");
}

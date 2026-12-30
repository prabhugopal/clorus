//! Kernels over slices, to lend buffers to.

/// Where the slice's elements are: the same address for a buffer each call
/// (its own memory), a new one for an array (a copy).
pub fn address(xs: &[f32]) -> u64 {
    xs.as_ptr() as u64
}

pub fn sum(xs: &[f32]) -> f64 {
    xs.iter().map(|x| f64::from(*x)).sum()
}

pub fn scale(xs: &mut [f32], k: f32) {
    for x in xs {
        *x *= k;
    }
}

pub fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| f64::from(*x) * f64::from(*y)).sum()
}

/// `dst[i] += src[i]`.
pub fn add_into(dst: &mut [f32], src: &[f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += *s;
    }
}

/// Each element set to `f(i)`, while `xs` is lent `&mut`.
pub fn fill_with(xs: &mut [f32], f: impl Fn(i64) -> f64) {
    for (i, x) in xs.iter_mut().enumerate() {
        *x = f(i as i64) as f32;
    }
}

pub fn total_i64(xs: &[i64]) -> i64 {
    xs.iter().sum()
}

pub fn count_up(xs: &mut [i64]) {
    for (i, x) in xs.iter_mut().enumerate() {
        *x = i as i64;
    }
}

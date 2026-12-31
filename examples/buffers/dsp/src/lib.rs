//! Signal kernels over slices of `f32`: plain Rust, knowing nothing of
//! Clorus. Each takes `&[f32]` or `&mut [f32]`, as Rust code is written.

/// `xs[i] = sin(2π · cycles · i / n)`.
pub fn fill_sine(xs: &mut [f32], cycles: f64) {
    let n = xs.len() as f64;
    for (i, x) in xs.iter_mut().enumerate() {
        *x = (std::f64::consts::TAU * cycles * i as f64 / n).sin() as f32;
    }
}

/// Adds noise in `[-amount, amount)` from a seeded generator, so every run
/// adds the same noise.
pub fn add_noise(xs: &mut [f32], amount: f32, seed: u64) {
    let mut state = seed;
    for x in xs {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let unit = (state >> 40) as f32 / (1u64 << 24) as f32;
        *x += amount * (2.0 * unit - 1.0);
    }
}

pub fn scale(xs: &mut [f32], k: f32) {
    for x in xs {
        *x *= k;
    }
}

pub fn offset(xs: &mut [f32], by: f32) {
    for x in xs {
        *x += by;
    }
}

pub fn clamp(xs: &mut [f32], lo: f32, hi: f32) {
    for x in xs {
        *x = x.clamp(lo, hi);
    }
}

/// A moving average: `dst[i]` is the mean of `src` over the `width`
/// samples ending at `i`.
pub fn smooth(dst: &mut [f32], src: &[f32], width: usize) {
    let mut sum = 0.0f64;
    for i in 0..src.len() {
        sum += f64::from(src[i]);
        if i >= width {
            sum -= f64::from(src[i - width]);
        }
        dst[i] = (sum / (i + 1).min(width) as f64) as f32;
    }
}

/// `dst[i] -= src[i]`.
pub fn subtract(dst: &mut [f32], src: &[f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d -= *s;
    }
}

pub fn rms(xs: &[f32]) -> f64 {
    let sum: f64 = xs.iter().map(|x| f64::from(*x) * f64::from(*x)).sum();
    (sum / xs.len() as f64).sqrt()
}

pub fn max_abs(xs: &[f32]) -> f64 {
    xs.iter().fold(0.0f64, |m, x| m.max(f64::from(x.abs())))
}

pub fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| f64::from(*x) * f64::from(*y)).sum()
}

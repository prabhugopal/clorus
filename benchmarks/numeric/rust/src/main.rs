//! The numeric benchmarks in plain Rust: the same algorithms, data layouts
//! and results as ../src/main.clrs, written as a Rust programmer would.

use std::time::Instant;

const BODIES: usize = 5;
const FIELDS: usize = 7;

fn nbody_system() -> Vec<f64> {
    let days = 365.24;
    let sm = 4.0 * std::f64::consts::PI * std::f64::consts::PI;
    let data: [[f64; 7]; 5] = [
        [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0],
        [4.84143144246472090e+00, -1.16032004402742839e+00, -1.03622044471123109e-01,
         1.66007664274403694e-03, 7.69901118419740425e-03, -6.90460016972063023e-05,
         9.54791938424326609e-04],
        [8.34336671824457987e+00, 4.12479856412430479e+00, -4.03523417114321381e-01,
         -2.76742510726862411e-03, 4.99852801234917238e-03, 2.30417297573763929e-05,
         2.85885980666130812e-04],
        [1.28943695621391310e+01, -1.51111514016986312e+01, -2.23307578892655734e-01,
         2.96460137564761618e-03, 2.37847173959480950e-03, -2.96589568540237556e-05,
         4.36624404335156298e-05],
        [1.53796971148509165e+01, -2.59193146099879641e+01, 1.79258772950371181e-01,
         2.68067772490389322e-03, 1.62824170038242295e-03, -9.51592254519715870e-05,
         5.15138902046611451e-05],
    ];
    let mut b = vec![0.0; BODIES * FIELDS];
    for i in 0..BODIES {
        let o = i * FIELDS;
        let d = data[i];
        b[o] = d[0];
        b[o + 1] = d[1];
        b[o + 2] = d[2];
        b[o + 3] = d[3] * days;
        b[o + 4] = d[4] * days;
        b[o + 5] = d[5] * days;
        b[o + 6] = d[6] * sm;
    }
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    for i in 0..BODIES {
        let o = i * FIELDS;
        let m = b[o + 6];
        px += b[o + 3] * m;
        py += b[o + 4] * m;
        pz += b[o + 5] * m;
    }
    b[3] = -px / sm;
    b[4] = -py / sm;
    b[5] = -pz / sm;
    b
}

fn energy(b: &[f64]) -> f64 {
    let mut e = 0.0;
    for i in 0..BODIES {
        let o = i * FIELDS;
        let m = b[o + 6];
        let (vx, vy, vz) = (b[o + 3], b[o + 4], b[o + 5]);
        e += 0.5 * (m * ((vx * vx + vy * vy) + vz * vz));
        for j in i + 1..BODIES {
            let p = j * FIELDS;
            let dx = b[o] - b[p];
            let dy = b[o + 1] - b[p + 1];
            let dz = b[o + 2] - b[p + 2];
            let d = ((dx * dx + dy * dy) + dz * dz).sqrt();
            e -= (m * b[p + 6]) / d;
        }
    }
    e
}

fn advance(b: &mut [f64], dt: f64) {
    for i in 0..BODIES {
        let o = i * FIELDS;
        for j in i + 1..BODIES {
            let p = j * FIELDS;
            let dx = b[o] - b[p];
            let dy = b[o + 1] - b[p + 1];
            let dz = b[o + 2] - b[p + 2];
            let d2 = (dx * dx + dy * dy) + dz * dz;
            let mag = dt / (d2 * d2.sqrt());
            let mi = b[o + 6] * mag;
            let mj = b[p + 6] * mag;
            b[o + 3] -= dx * mj;
            b[o + 4] -= dy * mj;
            b[o + 5] -= dz * mj;
            b[p + 3] += dx * mi;
            b[p + 4] += dy * mi;
            b[p + 5] += dz * mi;
        }
    }
    for i in 0..BODIES {
        let o = i * FIELDS;
        b[o] += dt * b[o + 3];
        b[o + 1] += dt * b[o + 4];
        b[o + 2] += dt * b[o + 5];
    }
}

fn nbody(steps: usize) -> String {
    let mut b = nbody_system();
    for _ in 0..steps {
        advance(&mut b, 0.01);
    }
    format!("{:.9}", energy(&b))
}

fn sn_a(i: i64, j: i64) -> f64 {
    let ij = i + j;
    1.0 / (((ij * (ij + 1)) >> 1) + (i + 1)) as f64
}

fn mul_av(v: &[f64], out: &mut [f64]) {
    let n = v.len();
    for i in 0..n {
        let mut s = 0.0;
        for j in 0..n {
            s += sn_a(i as i64, j as i64) * v[j];
        }
        out[i] = s;
    }
}

fn mul_atv(v: &[f64], out: &mut [f64]) {
    let n = v.len();
    for i in 0..n {
        let mut s = 0.0;
        for j in 0..n {
            s += sn_a(j as i64, i as i64) * v[j];
        }
        out[i] = s;
    }
}

fn mul_atav(v: &[f64], out: &mut [f64], tmp: &mut [f64]) {
    mul_av(v, tmp);
    mul_atv(tmp, out);
}

fn spectral_norm(n: usize) -> String {
    let mut u = vec![1.0; n];
    let mut v = vec![0.0; n];
    let mut tmp = vec![0.0; n];
    for _ in 0..10 {
        mul_atav(&u, &mut v, &mut tmp);
        mul_atav(&v, &mut u, &mut tmp);
    }
    let (mut vbv, mut vv) = (0.0, 0.0);
    for i in 0..n {
        vbv += u[i] * v[i];
        vv += v[i] * v[i];
    }
    format!("{:.9}", (vbv / vv).sqrt())
}

fn mandelbrot(n: i64) -> String {
    let mut inside = 0i64;
    for y in 0..n {
        for x in 0..n {
            let cr = (2.0 * x as f64) / n as f64 - 1.5;
            let ci = (2.0 * y as f64) / n as f64 - 1.0;
            let (mut zr, mut zi) = (0.0f64, 0.0f64);
            let mut in_set = 1;
            for _ in 0..50 {
                let (zr2, zi2) = (zr * zr, zi * zi);
                if zr2 + zi2 > 4.0 {
                    in_set = 0;
                    break;
                }
                zi = 2.0 * (zr * zi) + ci;
                zr = (zr2 - zi2) + cr;
            }
            inside += in_set;
        }
    }
    inside.to_string()
}

fn fannkuch(n: usize) -> String {
    let mut perm1: Vec<usize> = (0..n).collect();
    let mut perm = vec![0usize; n];
    let mut count = vec![0usize; n];
    let (mut max_flips, mut checksum, mut permutation) = (0i64, 0i64, 0i64);
    let mut r = n;
    loop {
        while r != 1 {
            count[r - 1] = r;
            r -= 1;
        }
        perm.copy_from_slice(&perm1);
        let mut flips = 0i64;
        loop {
            let k = perm[0];
            if k == 0 {
                break;
            }
            perm[..=k].reverse();
            flips += 1;
        }
        max_flips = max_flips.max(flips);
        checksum += if permutation % 2 == 0 { flips } else { -flips };
        loop {
            if r == n {
                return format!("{checksum} {max_flips}");
            }
            let p0 = perm1[0];
            for i in 0..r {
                perm1[i] = perm1[i + 1];
            }
            perm1[r] = p0;
            count[r] -= 1;
            if count[r] > 0 {
                break;
            }
            r += 1;
        }
        permutation += 1;
    }
}

fn matrix(n: usize, seed: usize) -> Vec<f64> {
    (0..n * n).map(|i| ((i * 7 + seed) % 13) as f64 / 13.0).collect()
}

fn matmul(n: usize) -> String {
    let a = matrix(n, 1);
    let b = matrix(n, 5);
    let mut c = vec![0.0; n * n];
    for i in 0..n {
        for k in 0..n {
            let aik = a[i * n + k];
            for j in 0..n {
                c[i * n + j] += aik * b[k * n + j];
            }
        }
    }
    format!("{:.6}", c.iter().sum::<f64>())
}

#[derive(Clone, Copy)]
struct V3 {
    x: f64,
    y: f64,
    z: f64,
}

fn vadd(a: V3, b: V3) -> V3 {
    V3 { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z }
}

fn vmul(a: V3, s: f64) -> V3 {
    V3 { x: a.x * s, y: a.y * s, z: a.z * s }
}

fn particles(n: usize, steps: usize) -> String {
    let dt = 0.01;
    let g = V3 { x: 0.0, y: -9.8, z: 0.0 };
    let mut ps: Vec<V3> = (0..n).map(|i| V3 { x: i as f64, y: 0.0, z: 0.0 }).collect();
    let mut vs: Vec<V3> = (0..n).map(|i| V3 { x: 1.0, y: (i % 17) as f64, z: 0.5 }).collect();
    for _ in 0..steps {
        vs = vs.iter().map(|&v| vadd(v, vmul(g, dt))).collect();
        ps = ps.iter().zip(&vs).map(|(&p, &v)| vadd(p, vmul(v, dt))).collect();
    }
    format!("{:.6}", ps.iter().fold(0.0, |acc, p| acc + p.y))
}

fn run(label: &str, f: &dyn Fn() -> String) {
    for _ in 0..3 {
        std::hint::black_box(f());
    }
    let mut runs: Vec<(u128, String)> = (0..5)
        .map(|_| {
            let t = Instant::now();
            let r = std::hint::black_box(f());
            (t.elapsed().as_nanos(), r)
        })
        .collect();
    let result = runs[0].1.clone();
    runs.sort_by_key(|r| r.0);
    println!("{label}\t{:.2}\t{result}", runs[2].0 as f64 / 1e6);
}

fn main() {
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    let benchmarks: [(&str, &dyn Fn() -> String); 6] = [
        ("nbody", &|| nbody(1_000_000)),
        ("spectral-norm", &|| spectral_norm(1000)),
        ("mandelbrot", &|| mandelbrot(1000)),
        ("fannkuch", &|| fannkuch(10)),
        ("matmul", &|| matmul(300)),
        ("vec3-records", &|| particles(100_000, 10)),
    ];
    for (label, f) in benchmarks {
        if wanted.is_empty() || wanted.iter().any(|w| w == label) {
            run(label, f);
        }
    }
}

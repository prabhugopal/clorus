//! Rust values Clorus code holds and gives back: tuples, bytes, async
//! methods borrowing what they are called on, and a generic function
//! given a value of a type `rustc`'s list of the trait's types leaves out.

use std::sync::atomic::{AtomicI64, Ordering};

pub struct Point {
    x: i64,
    y: i64,
}

pub struct Label(String);

/// A constant of a crate's: what Clorus uses as a value, as Clojure's
/// `Math/PI`.
pub const ORIGIN_X: i64 = 0;

impl Point {
    /// An associated constant, of a type of the crate's own: a value whose
    /// methods Clorus calls, as gpui's `FontWeight::BOLD`.
    pub const UNIT: Point = Point { x: 1, y: 1 };

    pub fn new(x: i64, y: i64) -> Point {
        Point { x, y }
    }
    pub fn x(&self) -> i64 {
        self.x
    }
    pub fn y(&self) -> i64 {
        self.y
    }
    pub fn zone(&self) -> Zone {
        Zone(self.x + self.y)
    }
    /// `n` points from this one, one step right each: an iterator that
    /// borrows what it is called on, of items that borrow nothing, as
    /// aho-corasick's `find_iter` gives `Match`es.
    pub fn steps(&self, n: i64) -> impl Iterator<Item = Point> + '_ {
        (1..=n).map(move |i| Point::new(self.x + i, self.y))
    }
}

impl Label {
    pub fn text(&self) -> String {
        self.0.clone()
    }
}

/// A tuple of Rust values: a vector of two handles.
pub fn split(x: i64, y: i64) -> (Point, Label) {
    (Point::new(x, y), Label(format!("{x},{y}")))
}

/// A tuple of a Rust value and a number.
pub fn counted(x: i64) -> (Point, i64) {
    (Point::new(x, 0), x * 10)
}

/// A name and a point, `"home:3,4"`: a `Result` whose tuple borrows the
/// text given (the name) and holds a Rust value that does not, as pest's
/// `parse_and_optimize` gives its rules.
pub fn tagged(text: &str) -> Result<(&str, Point), String> {
    let (name, point) = text.split_once(':').ok_or_else(|| format!("no tag in {text:?}"))?;
    let (p, _) = parsed(point)?;
    Ok((name, p))
}

/// A tuple in a `Result`, as `accept` returns one.
pub fn parsed(text: &str) -> Result<(Point, Label), String> {
    let (x, y) = text.split_once(',').ok_or_else(|| format!("no comma in {text:?}"))?;
    let x: i64 = x.trim().parse().map_err(|_| format!("{x:?} is no number"))?;
    let y: i64 = y.trim().parse().map_err(|_| format!("{y:?} is no number"))?;
    Ok(split(x, y))
}

pub fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().map(|b| *b as u64).sum()
}

pub fn owned_len(bytes: Vec<u8>) -> usize {
    bytes.len()
}

pub fn first_byte(bytes: &[u8]) -> u8 {
    bytes[0]
}

pub fn byte(b: u8) -> u8 {
    b
}

/// Writes into the array it is given, as Java's `read(buf)` does.
pub fn fill(buf: &mut [u8], byte: u8) {
    buf.fill(byte);
}

pub fn scale(xs: &mut [f64], by: f64) {
    for x in xs {
        *x *= by;
    }
}

/// Slices of each primitive array's elements, taken as they are.
pub fn sum_f32(xs: &[f32]) -> f64 {
    xs.iter().map(|x| *x as f64).sum()
}

pub fn sum_longs(xs: &[i64]) -> i64 {
    xs.iter().sum()
}

pub fn count_true(xs: &[bool]) -> usize {
    xs.iter().filter(|x| **x).count()
}

pub fn text_of(cs: &[char]) -> String {
    cs.iter().collect()
}

/// Two arrays at once, one read and one written.
pub fn copy_into(from: &[u8], to: &mut [u8]) -> usize {
    let n = from.len().min(to.len());
    to[..n].copy_from_slice(&from[..n]);
    n
}

pub struct Counter {
    n: AtomicI64,
}

impl Counter {
    pub fn new() -> Counter {
        Counter { n: AtomicI64::new(0) }
    }
    /// A future borrowing the counter, as `TcpStream::write_all`'s does.
    pub async fn bump(&self, by: i64) -> i64 {
        self.n.fetch_add(by, Ordering::SeqCst) + by
    }
    pub async fn read(&self) -> i64 {
        self.n.load(Ordering::SeqCst)
    }
    /// A borrowing future whose output is a tuple holding a type no other
    /// call returns, as `TcpListener::accept`'s holds its stream.
    pub async fn take(&self) -> (Ticket, i64) {
        let n = self.n.fetch_add(1, Ordering::SeqCst) + 1;
        (Ticket { n }, n * 10)
    }
}

/// What only [`Counter::take`]'s output holds.
pub struct Ticket {
    n: i64,
}

impl Ticket {
    pub fn number(&self) -> i64 {
        self.n
    }
}

impl Default for Counter {
    fn default() -> Counter {
        Counter::new()
    }
}

/// A future borrowing its argument.
pub async fn sum_of(xs: &[i64]) -> i64 {
    xs.iter().sum()
}

/// A trait more types implement than `rustc` lists in an error.
pub trait Shape {
    fn sides(&self) -> i64;
}

#[derive(Clone)]
pub struct Zone(i64);

macro_rules! shapes {
    ($($name:ident $sides:literal),*) => {$(
        pub struct $name;
        impl Shape for $name {
            fn sides(&self) -> i64 {
                $sides
            }
        }
    )*};
}
shapes!(Angle 1, Bar 2, Corner 3, Disc 4, Edge 5, Facet 6, Gon 7, Hex 8, Iso 9, Join 10, Kite 11);

impl Shape for Zone {
    fn sides(&self) -> i64 {
        self.0
    }
}

pub fn sides_of(shape: impl Shape) -> i64 {
    shape.sides()
}

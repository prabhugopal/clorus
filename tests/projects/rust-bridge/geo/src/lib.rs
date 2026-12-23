//! A crate a Clorus program calls through the bridge.

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl std::fmt::Display for Point {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

impl Point {
    pub fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    pub fn origin() -> Point {
        Point::new(0.0, 0.0)
    }

    pub fn dist(&self, other: &Point) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }

    pub fn scaled(&self, k: f64) -> Point {
        Point::new(self.x * k, self.y * k)
    }
}

pub fn sum(xs: Vec<i64>) -> i64 {
    xs.iter().sum()
}

pub fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

pub fn checked_div(a: i64, b: i64) -> Result<i64, String> {
    if b == 0 { Err("divide by zero".into()) } else { Ok(a / b) }
}

pub fn parse_point(s: &str) -> Result<Point, String> {
    let (x, y) = s.split_once(',').ok_or_else(|| format!("not a point: {s}"))?;
    Ok(Point::new(x.trim().parse().map_err(|e| format!("{e}"))?, y.trim().parse().map_err(|e| format!("{e}"))?))
}

pub fn find(xs: Vec<i64>, x: i64) -> Option<usize> {
    xs.iter().position(|y| *y == x)
}

pub fn shout<S: AsRef<str>>(s: S) -> String {
    s.as_ref().to_uppercase()
}

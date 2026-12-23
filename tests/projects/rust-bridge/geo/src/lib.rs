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

    /// `&mut self`: the handle's value changes.
    pub fn translate(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
    }

    /// `self` of a `Clone` type: called on a copy.
    pub fn into_pair(self) -> (f64, f64) {
        (self.x, self.y)
    }

    /// A reference into the value, copied out.
    pub fn x_ref(&self) -> &f64 {
        &self.x
    }

    /// A value that borrows the point: Clorus cannot hold it.
    pub fn coords(&self) -> std::slice::Iter<'_, f64> {
        std::slice::from_ref(&self.x).iter()
    }

    /// Generic in its argument.
    pub fn label<S: AsRef<str>>(&self, name: S) -> String {
        format!("{}{}", name.as_ref(), self)
    }
}

/// Built step by step; `build` takes it, as it cannot be copied.
pub struct PathBuilder {
    points: Vec<Point>,
}

pub struct Path {
    pub points: Vec<Point>,
}

impl PathBuilder {
    pub fn new() -> PathBuilder {
        PathBuilder { points: Vec::new() }
    }

    pub fn push(&mut self, p: &Point) {
        self.points.push(p.clone());
    }

    pub fn build(self) -> Path {
        Path { points: self.points }
    }
}

impl Path {
    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn length(&self) -> f64 {
        self.points.windows(2).map(|w| w[0].dist(&w[1])).sum()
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

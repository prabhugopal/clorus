//! Plain Rust, as any crate is written: Clorus calls it through its bridge
//! with no wrappers and no FFI types (see docs/RUST_INTEROP.md).

/// Numbers come in and go out as Clorus's numbers.
pub fn add(x: f64, y: f64) -> f64 {
    x + y
}

pub fn factorial(n: u64) -> u64 {
    (1..=n).product()
}

/// Strings are borrowed or owned, as the function asks.
pub fn greet(name: &str) -> String {
    format!("Hello, {name}!")
}

pub fn shout(s: &str) -> String {
    s.to_uppercase()
}

pub fn negate(b: bool) -> bool {
    !b
}

/// A type of the crate's own: Clorus holds it as a handle, calls its
/// methods, and drops it when it is no longer used.
#[derive(Debug, Clone, PartialEq)]
pub struct Counter {
    value: i64,
}

impl Counter {
    pub fn new(start: i64) -> Counter {
        Counter { value: start }
    }

    pub fn bump(&mut self) -> i64 {
        self.value += 1;
        self.value
    }

    pub fn peek(&self) -> i64 {
        self.value
    }

    pub fn reset(&mut self, to: i64) {
        self.value = to;
    }
}

impl std::fmt::Display for Counter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#counter {}", self.value)
    }
}

/// `None` is nil.
pub fn counter_from(start: i64) -> Option<Counter> {
    (start >= 0).then(|| Counter::new(start))
}

/// `Err` is an exception, its message the error's.
pub fn checked_counter(start: i64) -> Result<Counter, String> {
    if start == 0 {
        Err(format!("refused a counter starting at {start}"))
    } else {
        Ok(Counter::new(start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_count() {
        let mut c = Counter::new(0);
        assert_eq!(c.bump(), 1);
        c.reset(10);
        assert_eq!(c.peek(), 10);
        assert!(counter_from(-1).is_none());
        assert!(checked_counter(0).is_err());
        assert_eq!(factorial(5), 120);
    }
}

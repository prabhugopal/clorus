//! A persistent balanced search tree: what sorted maps and sets are, as
//! Clojure's `PersistentTreeMap`.
//!
//! An AVL tree of shared, immutable nodes: an insertion or removal copies
//! only the path from the root to the key (O(log n)) and shares the rest
//! with the tree it came from. Keys are ordered by an [`Order`]: Clojure's
//! `compare`, or a comparator function. Comparing can throw (keys that do
//! not order), so every operation that compares returns the exception.
//!
//! Each node holds a reference to its key and value; a node releases them
//! when the last tree sharing it is dropped.

use crate::value::Value;
use std::sync::Arc;

/// How keys are ordered: `compare`, or a comparator function.
pub(crate) struct Order {
    /// The comparator, retained; null for `compare`.
    by: *mut Value,
}

// The comparator is only called, never changed, and values are refcounted
// atomically.
unsafe impl Send for Order {}
unsafe impl Sync for Order {}

impl Order {
    /// Order by `by` (borrowed), or by `compare` when null or nil.
    pub(crate) fn new(by: *mut Value) -> Arc<Order> {
        let natural = by.is_null() || unsafe { crate::value::tag_of(by) } == crate::value::ValueTag::Nil;
        if !natural {
            unsafe { crate::value::clorus_retain(by) };
        }
        Arc::new(Order { by: if natural { std::ptr::null_mut() } else { by } })
    }

    pub(crate) unsafe fn compare(&self, a: *mut Value, b: *mut Value) -> Result<i64, *mut Value> {
        if self.by.is_null() {
            unsafe { crate::order::compare(a, b) }
        } else {
            unsafe { crate::order::compare_with(self.by, a, b) }
        }
    }
}

impl Drop for Order {
    fn drop(&mut self) {
        if !self.by.is_null() {
            unsafe { crate::value::clorus_release(self.by) };
        }
    }
}

pub(crate) type Link = Option<Arc<Node>>;

pub(crate) struct Node {
    pub(crate) key: *mut Value,
    pub(crate) val: *mut Value,
    height: u32,
    left: Link,
    right: Link,
}

unsafe impl Send for Node {}
unsafe impl Sync for Node {}

impl Drop for Node {
    fn drop(&mut self) {
        unsafe { crate::value::clorus_release(self.key) };
        unsafe { crate::value::clorus_release(self.val) };
    }
}

fn height(link: &Link) -> u32 {
    link.as_ref().map_or(0, |n| n.height)
}

/// A node holding `key` and `val` (borrowed: the node takes its own
/// references) over `left` and `right`.
fn node(key: *mut Value, val: *mut Value, left: Link, right: Link) -> Arc<Node> {
    unsafe { crate::value::clorus_retain(key) };
    unsafe { crate::value::clorus_retain(val) };
    Arc::new(Node { key, val, height: 1 + height(&left).max(height(&right)), left, right })
}

/// A node over `left` and `right`, rotated so their heights differ by at
/// most one (they differ by at most two before).
fn balanced(key: *mut Value, val: *mut Value, left: Link, right: Link) -> Arc<Node> {
    let (hl, hr) = (height(&left), height(&right));
    if hl > hr + 1 {
        let l = left.expect("a taller left subtree");
        if height(&l.left) >= height(&l.right) {
            // Single right rotation.
            node(l.key, l.val, l.left.clone(), Some(node(key, val, l.right.clone(), right)))
        } else {
            // Left-right: lift the left child's right child.
            let lr = l.right.as_ref().expect("a taller inner subtree");
            node(
                lr.key,
                lr.val,
                Some(node(l.key, l.val, l.left.clone(), lr.left.clone())),
                Some(node(key, val, lr.right.clone(), right)),
            )
        }
    } else if hr > hl + 1 {
        let r = right.expect("a taller right subtree");
        if height(&r.right) >= height(&r.left) {
            node(r.key, r.val, Some(node(key, val, left, r.left.clone())), r.right.clone())
        } else {
            let rl = r.left.as_ref().expect("a taller inner subtree");
            node(
                rl.key,
                rl.val,
                Some(node(key, val, left, rl.left.clone())),
                Some(node(r.key, r.val, rl.right.clone(), r.right.clone())),
            )
        }
    } else {
        node(key, val, left, right)
    }
}

/// The node holding `key`, if any.
pub(crate) unsafe fn get<'a>(mut link: &'a Link, order: &Order, key: *mut Value) -> Result<Option<&'a Node>, *mut Value> {
    while let Some(n) = link {
        let c = unsafe { order.compare(key, n.key) }?;
        if c == 0 {
            return Ok(Some(n));
        }
        link = if c < 0 { &n.left } else { &n.right };
    }
    Ok(None)
}

/// `link` with `key` mapped to `val` (both borrowed), and whether the key
/// is new. A key already present keeps its place and its key object, as
/// Clojure's tree map keeps it; a value identical to the present one
/// changes nothing.
pub(crate) unsafe fn insert(link: &Link, order: &Order, key: *mut Value, val: *mut Value) -> Result<(Link, bool), *mut Value> {
    let Some(n) = link else {
        return Ok((Some(node(key, val, None, None)), true));
    };
    let c = unsafe { order.compare(key, n.key) }?;
    if c == 0 {
        if n.val == val {
            return Ok((link.clone(), false));
        }
        return Ok((Some(node(n.key, val, n.left.clone(), n.right.clone())), false));
    }
    if c < 0 {
        let (left, added) = unsafe { insert(&n.left, order, key, val) }?;
        Ok((Some(balanced(n.key, n.val, left, n.right.clone())), added))
    } else {
        let (right, added) = unsafe { insert(&n.right, order, key, val) }?;
        Ok((Some(balanced(n.key, n.val, n.left.clone(), right)), added))
    }
}

/// `link` without its least node, and that node.
fn remove_first(n: &Arc<Node>) -> (Link, Arc<Node>) {
    match &n.left {
        None => (n.right.clone(), n.clone()),
        Some(left) => {
            let (rest, first) = remove_first(left);
            (Some(balanced(n.key, n.val, rest, n.right.clone())), first)
        }
    }
}

/// `link` without `key`, and whether it was there.
pub(crate) unsafe fn remove(link: &Link, order: &Order, key: *mut Value) -> Result<(Link, bool), *mut Value> {
    let Some(n) = link else {
        return Ok((None, false));
    };
    let c = unsafe { order.compare(key, n.key) }?;
    if c == 0 {
        let joined = match (&n.left, &n.right) {
            (None, right) => right.clone(),
            (left, None) => left.clone(),
            (left, Some(right)) => {
                // The next key up takes the removed one's place.
                let (rest, next) = remove_first(right);
                Some(balanced(next.key, next.val, left.clone(), rest))
            }
        };
        return Ok((joined, true));
    }
    let (child, removed) = unsafe { remove(if c < 0 { &n.left } else { &n.right }, order, key) }?;
    if !removed {
        return Ok((link.clone(), false));
    }
    Ok((
        Some(if c < 0 {
            balanced(n.key, n.val, child, n.right.clone())
        } else {
            balanced(n.key, n.val, n.left.clone(), child)
        }),
        true,
    ))
}

/// Every entry, in key order (`ascending`) or reverse, borrowed.
pub(crate) fn entries(link: &Link, ascending: bool, out: &mut Vec<(*mut Value, *mut Value)>) {
    if let Some(n) = link {
        let (first, last) = if ascending { (&n.left, &n.right) } else { (&n.right, &n.left) };
        entries(first, ascending, out);
        out.push((n.key, n.val));
        entries(last, ascending, out);
    }
}

/// The entries from `key` on, borrowed: in ascending order those whose key
/// is at least `key`, in descending order those at most `key`, as
/// Clojure's `seqFrom`. Visits only the nodes on the way.
pub(crate) unsafe fn entries_from(
    link: &Link,
    order: &Order,
    key: *mut Value,
    ascending: bool,
    out: &mut Vec<(*mut Value, *mut Value)>,
) -> Result<(), *mut Value> {
    let Some(n) = link else {
        return Ok(());
    };
    let c = unsafe { order.compare(key, n.key) }?;
    // Whether this node is in the range.
    let included = if ascending { c <= 0 } else { c >= 0 };
    if included {
        let (toward_key, away) = if ascending { (&n.left, &n.right) } else { (&n.right, &n.left) };
        (unsafe { entries_from(toward_key, order, key, ascending, out) })?;
        out.push((n.key, n.val));
        entries(away, ascending, out);
    } else {
        (unsafe { entries_from(if ascending { &n.right } else { &n.left }, order, key, ascending, out) })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(link: &Link, ascending: bool) -> Vec<i64> {
        let mut out = Vec::new();
        entries(link, ascending, &mut out);
        out.iter().map(|(k, _)| unsafe { crate::value::long_of(*k) }).collect()
    }

    fn check_balanced(link: &Link) -> u32 {
        match link {
            None => 0,
            Some(n) => {
                let (l, r) = (check_balanced(&n.left), check_balanced(&n.right));
                assert!(l.abs_diff(r) <= 1, "unbalanced");
                assert_eq!(n.height, 1 + l.max(r));
                n.height
            }
        }
    }

    #[test]
    fn inserts_removes_and_stays_balanced() {
        let order = Order::new(std::ptr::null_mut());
        let mut tree: Link = None;
        // A scrambled insertion order.
        let n = 500i64;
        for i in 0..n {
            let k = Value::long((i * 7919) % n);
            let (next, added) = unsafe { insert(&tree, &order, k, k) }.unwrap();
            assert!(added);
            unsafe { crate::value::clorus_release(k) };
            tree = next;
        }
        check_balanced(&tree);
        assert_eq!(keys(&tree, true), (0..n).collect::<Vec<_>>());
        assert_eq!(keys(&tree, false), (0..n).rev().collect::<Vec<_>>());
        // Removing every other key; an older version is unchanged.
        let before = tree.clone();
        for i in (0..n).step_by(2) {
            let k = Value::long(i);
            let (next, removed) = unsafe { remove(&tree, &order, k) }.unwrap();
            assert!(removed);
            unsafe { crate::value::clorus_release(k) };
            tree = next;
        }
        check_balanced(&tree);
        assert_eq!(keys(&tree, true), (1..n).step_by(2).collect::<Vec<_>>());
        assert_eq!(keys(&before, true).len(), n as usize);
        // Seeking.
        let from = Value::long(100);
        let mut out = Vec::new();
        unsafe { entries_from(&tree, &order, from, true, &mut out) }.unwrap();
        assert_eq!(unsafe { crate::value::long_of(out[0].0) }, 101);
        out.clear();
        unsafe { entries_from(&tree, &order, from, false, &mut out) }.unwrap();
        assert_eq!(unsafe { crate::value::long_of(out[0].0) }, 99);
        unsafe { crate::value::clorus_release(from) };
    }
}

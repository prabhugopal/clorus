//! Host objects: runtime values that are objects of a class with methods,
//! as Java's are, such as a regex matcher (`re-matcher`) and a file
//! (`clojure.java.io/file`). Each is a Rust type implementing [`HostObject`]:
//! its class (from the class table), the methods `(.name x …)` calls, and
//! Java's `equals`, `hashCode`, `toString` and `compareTo` where it has
//! them. One value tag holds them all, so a new kind of object needs no
//! change to how values are compared, hashed, printed or freed.

use crate::value::{Value, ValueTag};
use std::any::Any;
use std::cmp::Ordering;

pub trait HostObject: Any + Send + Sync {
    /// Its class, as the class table names it (`Matcher`, `File`).
    fn class(&self) -> &'static str;

    /// `(.name this args…)`: the result (owned), or None when it has no
    /// method `name` taking `args`. Arguments are borrowed.
    ///
    /// # Safety
    ///
    /// `this` is the live value holding this object and each of `args` a
    /// live value: see the [calling convention](crate#calling-convention).
    unsafe fn method(&self, this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value>;

    /// Java's `equals` with another object of the same Rust type (`other`
    /// is never this object itself); identity when it has none.
    fn equals(&self, _other: &dyn HostObject) -> bool {
        false
    }

    /// Java's `hashCode`; None for identity.
    fn hash(&self) -> Option<i32> {
        None
    }

    /// Java's `toString`; None for Object's, `Class@hash`.
    fn text(&self) -> Option<String> {
        None
    }

    /// `(this args…)`, for an object that is a function (Clojure's IFn);
    /// None when it is not one. Arguments are borrowed.
    ///
    /// # Safety
    ///
    /// Each of `args` is a live value: see the [calling convention](crate#calling-convention).
    unsafe fn invoke(&self, _args: &[*mut Value]) -> Option<*mut Value> {
        None
    }

    /// Java's `compareTo` with another object of the same Rust type; None
    /// when the class is not Comparable.
    fn compare(&self, _other: &dyn HostObject) -> Option<Ordering> {
        None
    }

    fn as_any(&self) -> &dyn Any;
}

/// A new value holding `object`.
pub fn host_value(object: impl HostObject) -> *mut Value {
    let boxed: Box<dyn HostObject> = Box::new(object);
    Value::from_ptr(ValueTag::Host, Box::into_raw(Box::new(boxed)) as *mut u8)
}

/// The host object `val` holds, borrowed.
pub(crate) unsafe fn host_of<'a>(val: *mut Value) -> Option<&'a dyn HostObject> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Host).then(|| unsafe { &**((*val).as_ptr() as *const Box<dyn HostObject>) })
}

/// The host object `val` holds, when it is a `T`.
pub(crate) unsafe fn downcast<'a, T: HostObject>(val: *mut Value) -> Option<&'a T> {
    (unsafe { host_of(val) }).and_then(|object| object.as_any().downcast_ref::<T>())
}

/// Free the object a host value holds, when the value is released.
pub(crate) unsafe fn release(val: *mut Value) {
    drop(unsafe { Box::from_raw((*val).as_ptr() as *mut Box<dyn HostObject>) });
}

/// Whether two host objects are of one Rust type: what `equals` and
/// `compare` are asked about.
fn same_type(a: &dyn HostObject, b: &dyn HostObject) -> bool {
    a.as_any().type_id() == b.as_any().type_id()
}

/// Java's `equals` of two host values.
pub(crate) unsafe fn equal(a: *mut Value, b: *mut Value) -> bool {
    if unsafe { (*a).as_ptr() } == unsafe { (*b).as_ptr() } {
        return true;
    }
    match (unsafe { host_of(a) }, unsafe { host_of(b) }) {
        (Some(x), Some(y)) => same_type(x, y) && x.equals(y),
        _ => false,
    }
}

/// `compare` of two host values: None when they cannot be compared.
pub(crate) unsafe fn compare(a: *mut Value, b: *mut Value) -> Option<Ordering> {
    match (unsafe { host_of(a) }, unsafe { host_of(b) }) {
        (Some(x), Some(y)) if same_type(x, y) => x.compare(y),
        _ => None,
    }
}

/// The string `val` is, borrowed: a method's string argument.
pub(crate) unsafe fn string_arg<'a>(val: *mut Value) -> Option<&'a str> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::String).then(|| unsafe { (*val).as_string() })
}

/// The integer `val` is: a method's int argument.
pub(crate) unsafe fn int_arg(val: *mut Value) -> Option<i64> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Long).then(|| unsafe { crate::value::long_of(val) })
}

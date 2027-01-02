//! Arrays, as Java's that Clojure uses: fixed-length, mutable, compared by
//! identity, each holding one element type. Primitive arrays (`long-array`,
//! `double-array`, ...) store their elements unboxed and contiguous, as
//! `[i64]`, `[f64]`, `[f32]` and so on: the flat data typed code reads
//! without allocating. An object array holds values, and remembers the
//! class it was made for (`(into-array String xs)`), for its class name.
//!
//! As Java arrays, they are not synchronized: two threads writing one
//! element race, and a reader sees one value or the other. Java defines
//! that race; Rust makes it undefined behavior unless every access is
//! atomic, so each primitive element is an atomic cell, read and written
//! relaxed (compiled code: LLVM's `unordered`, the ordering made for
//! Java's arrays), which costs nothing on x86 or ARM. An object array's
//! slots are read with their value retained, and replaced, under a short
//! lock, as an atom's is: unlocked, a reader could retain a value another
//! thread had just replaced and freed.

use crate::value::release_all;
use crate::interfaces::{Counted, ILookup, Indexed, Raises, Seqable, ValueType};
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use crate::lock::SpinLock;
use std::cell::UnsafeCell;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicI32, AtomicI64, AtomicI8, AtomicU32, AtomicU64};

/// An array's element type, as Java's primitive types and `Object`. The
/// discriminants are part of the array header compiled code reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    Object,
}

impl Kind {
    /// The kind a type names: a primitive (`long`, or `Long/TYPE`'s symbol)
    /// or, for anything else, `Object`.
    pub(crate) fn named(name: &str) -> Kind {
        match name {
            "boolean" => Kind::Boolean,
            "byte" => Kind::Byte,
            "char" => Kind::Char,
            "short" => Kind::Short,
            "int" => Kind::Int,
            "long" => Kind::Long,
            "float" => Kind::Float,
            "double" => Kind::Double,
            _ => Kind::Object,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Boolean => "boolean",
            Kind::Byte => "byte",
            Kind::Char => "char",
            Kind::Short => "short",
            Kind::Int => "int",
            Kind::Long => "long",
            Kind::Float => "float",
            Kind::Double => "double",
            Kind::Object => "java.lang.Object",
        }
    }

    /// The JVM descriptor letter of a primitive kind (`[J` is `long[]`).
    pub(crate) fn descriptor(self) -> char {
        match self {
            Kind::Boolean => 'Z',
            Kind::Byte => 'B',
            Kind::Char => 'C',
            Kind::Short => 'S',
            Kind::Int => 'I',
            Kind::Long => 'J',
            Kind::Float => 'F',
            Kind::Double => 'D',
            Kind::Object => 'L',
        }
    }

    /// Java's widening order of the numeric kinds: a value of a kind widens
    /// to every kind of a higher rank (`char` widens to `int` and up).
    fn widens_to(self, to: Kind) -> bool {
        let rank = |k: Kind| match k {
            Kind::Byte => Some(1),
            Kind::Short => Some(2),
            Kind::Char => Some(2),
            Kind::Int => Some(3),
            Kind::Long => Some(4),
            Kind::Float => Some(5),
            Kind::Double => Some(6),
            _ => None,
        };
        self == to
            || match (rank(self), rank(to)) {
                (Some(a), Some(b)) => a < b && !(self == Kind::Byte && to == Kind::Char) && to != Kind::Char,
                _ => false,
            }
    }
}

/// An array's elements, unboxed for the primitive kinds, each in an
/// atomic cell of its own layout (a char, a float and a double as their
/// bits); an object array's values are owned.
enum Elements {
    Boolean(Box<[AtomicBool]>),
    Byte(Box<[AtomicI8]>),
    Char(Box<[AtomicU32]>),
    Short(Box<[AtomicI16]>),
    Int(Box<[AtomicI32]>),
    Long(Box<[AtomicI64]>),
    Float(Box<[AtomicU32]>),
    Double(Box<[AtomicU64]>),
    /// Each slot read or replaced only while holding the array's `slots`.
    Object(Box<[UnsafeCell<*mut Value>]>),
}

/// An atomic cell a primitive element lives in, read and written relaxed.
trait Cell: Sized {
    type Bits: Copy;
    fn new(bits: Self::Bits) -> Self;
    fn get(&self) -> Self::Bits;
    fn set(&self, bits: Self::Bits);
}

macro_rules! cells {
    ($($cell:ty => $bits:ty),*) => {$(
        impl Cell for $cell {
            type Bits = $bits;
            fn new(bits: $bits) -> Self {
                <$cell>::new(bits)
            }
            fn get(&self) -> $bits {
                self.load(Relaxed)
            }
            fn set(&self, bits: $bits) {
                self.store(bits, Relaxed)
            }
        }
    )*};
}
cells!(AtomicBool => bool, AtomicI8 => i8, AtomicI16 => i16, AtomicI32 => i32, AtomicI64 => i64, AtomicU32 => u32, AtomicU64 => u64);

/// `items` as the cells holding them, without copying.
///
/// # Safety
///
/// `C` is the atomic type of `T`'s layout: same size, alignment and
/// valid bits (`AtomicI64` for `i64`, `AtomicU32` for a char's bits).
unsafe fn into_cells<T, C: Cell<Bits = T>>(items: Box<[T]>) -> Box<[C]> {
    const { assert!(size_of::<T>() == size_of::<C>() && align_of::<T>() == align_of::<C>()) };
    // SAFETY: the same layout, as the caller promises.
    unsafe { Box::from_raw(Box::into_raw(items) as *mut [C]) }
}

/// A copy of `cells`, each read once.
fn copied<C: Cell>(cells: &[C]) -> Box<[C]> {
    cells.iter().map(|cell| C::new(cell.get())).collect()
}

/// `len` zeroed cells, allocated zeroed (a `calloc`), as `vec![0; len]` is.
fn zeros<T: Clone + Default, C: Cell<Bits = T>>(len: usize) -> Box<[C]> {
    // SAFETY: each caller names a cell of its bits' layout.
    unsafe { into_cells(vec![T::default(); len].into_boxed_slice()) }
}

fn char_of(bits: u32) -> char {
    char::from_u32(bits).expect("a char array holds chars")
}

/// An array. Its header comes first and is laid out as C lays it out, so
/// compiled code reads it directly: `aget` and `aset` on an array known to
/// hold longs or doubles check the kind and the bounds and load or store
/// the element in place (see the compiler's primitives).
#[repr(C)]
pub(crate) struct Array {
    /// The first element. An array's size is fixed, so its elements never
    /// move.
    data: *mut u8,
    /// The number of elements.
    len: usize,
    /// The element kind, as `Kind`'s discriminant (`Kind::Long as u8`).
    kind: u8,
    elements: Elements,
    /// For an object array, the class of its elements (`java.lang.String`).
    element_class: Option<String>,
    /// Held to read an object array's slot with its value retained, or to
    /// replace one: never while calling out of the runtime.
    slots: SpinLock<()>,
}

/// Byte offsets in an array's header, which compiled code reads.
pub const ARRAY_DATA_OFFSET: usize = std::mem::offset_of!(Array, data);
pub const ARRAY_LEN_OFFSET: usize = std::mem::offset_of!(Array, len);
pub const ARRAY_KIND_OFFSET: usize = std::mem::offset_of!(Array, kind);

// Primitive elements are atomic cells; object slots are read and written
// under `slots`, and their values are thread-safe.
unsafe impl Send for Array {}
unsafe impl Sync for Array {}

impl Drop for Array {
    fn drop(&mut self) {
        if let Elements::Object(items) = &mut self.elements {
            items.iter_mut().for_each(|v| unsafe { clorus_release(*v.get_mut()) });
        }
    }
}

/// Java's `(int)` of a double: truncated, saturating, NaN as 0.
fn double_to_int(d: f64) -> i32 {
    d as i32
}

/// A float element as a value: the double it widens to exactly, as Java's
/// arithmetic widens it (so `(* (aget (float-array [0.1]) 0) 3)` is
/// Clojure's 0.30000000447034836). Clorus has no Float, so it prints as
/// that double does, 0.10000000149011612, where Clojure prints 0.1.
fn float_value(f: f32) -> f64 {
    f64::from(f)
}

fn error(message: impl Into<String>) -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalArgument, &message.into())
}

fn type_mismatch() -> *mut Value {
    error("argument type mismatch")
}

impl Array {
    fn elements(&self) -> &Elements {
        &self.elements
    }

    /// Its elements and their number, when it holds those `element`
    /// names (`clorus_interop::ArrayElement`'s discriminant, which is
    /// `Kind`'s): what a bridge reads and writes them through.
    pub(crate) fn data_of(&self, element: u32) -> Option<(*mut u8, usize)> {
        (self.kind != Kind::Object as u8 && u32::from(self.kind) == element).then_some((self.data, self.len))
    }

    pub(crate) fn kind(&self) -> Kind {
        match self.elements() {
            Elements::Boolean(_) => Kind::Boolean,
            Elements::Byte(_) => Kind::Byte,
            Elements::Char(_) => Kind::Char,
            Elements::Short(_) => Kind::Short,
            Elements::Int(_) => Kind::Int,
            Elements::Long(_) => Kind::Long,
            Elements::Float(_) => Kind::Float,
            Elements::Double(_) => Kind::Double,
            Elements::Object(_) => Kind::Object,
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self.elements() {
            Elements::Boolean(e) => e.len(),
            Elements::Byte(e) => e.len(),
            Elements::Char(e) => e.len(),
            Elements::Short(e) => e.len(),
            Elements::Int(e) => e.len(),
            Elements::Long(e) => e.len(),
            Elements::Float(e) => e.len(),
            Elements::Double(e) => e.len(),
            Elements::Object(e) => e.len(),
        }
    }

    /// An array of `kind` of `len` default elements (zero, false, nil).
    /// The size of one element of a primitive `kind`, as a buffer lays
    /// its elements out (a char as its `u32` bits, a boolean as a byte).
    pub(crate) fn element_size(kind: Kind) -> usize {
        match kind {
            Kind::Boolean | Kind::Byte => 1,
            Kind::Short => 2,
            Kind::Char | Kind::Int | Kind::Float => 4,
            Kind::Long | Kind::Double => 8,
            Kind::Object => std::mem::size_of::<*mut Value>(),
        }
    }

    /// Its elements copied to `out`, each read once, relaxed (another
    /// thread writing one races definedly: the copy holds one value or the
    /// other). None for an object array.
    ///
    /// # Safety
    ///
    /// `out` has room for `len` elements of its kind, aligned for them.
    pub(crate) unsafe fn copy_elements_to(&self, out: *mut u8) -> Option<()> {
        unsafe fn each<C: Cell>(cells: &[C], out: *mut u8) {
            let out = out as *mut C::Bits;
            for (i, cell) in cells.iter().enumerate() {
                unsafe { out.add(i).write(cell.get()) };
            }
        }
        unsafe {
            match &self.elements {
                Elements::Boolean(c) => each(c, out),
                Elements::Byte(c) => each(c, out),
                Elements::Char(c) => each(c, out),
                Elements::Short(c) => each(c, out),
                Elements::Int(c) => each(c, out),
                Elements::Long(c) => each(c, out),
                Elements::Float(c) => each(c, out),
                Elements::Double(c) => each(c, out),
                Elements::Object(_) => return None,
            }
        }
        Some(())
    }

    /// An array of a primitive `kind` holding a copy of the `len` elements
    /// at `data`, laid out as `copy_elements_to` writes them.
    ///
    /// # Safety
    ///
    /// `data` holds `len` valid elements of `kind` (a boolean is 0 or 1, a
    /// char a scalar value), aligned for them, unchanged during the copy.
    pub(crate) unsafe fn from_elements(kind: Kind, data: *const u8, len: usize) -> Array {
        unsafe fn cells<C: Cell>(data: *const u8, len: usize) -> Box<[C]> {
            let data = data as *const C::Bits;
            (0..len).map(|i| C::new(unsafe { data.add(i).read() })).collect()
        }
        let elements = unsafe {
            match kind {
                Kind::Boolean => Elements::Boolean(cells(data, len)),
                Kind::Byte => Elements::Byte(cells(data, len)),
                Kind::Char => Elements::Char(cells(data, len)),
                Kind::Short => Elements::Short(cells(data, len)),
                Kind::Int => Elements::Int(cells(data, len)),
                Kind::Long => Elements::Long(cells(data, len)),
                Kind::Float => Elements::Float(cells(data, len)),
                Kind::Double => Elements::Double(cells(data, len)),
                Kind::Object => unreachable!("a buffer holds a primitive kind"),
            }
        };
        Array::with(elements, None)
    }

    fn zeroed(kind: Kind, len: usize, element_class: Option<String>) -> Array {
        let elements = match kind {
            Kind::Boolean => Elements::Boolean(zeros(len)),
            Kind::Byte => Elements::Byte(zeros(len)),
            Kind::Char => Elements::Char(zeros(len)),
            Kind::Short => Elements::Short(zeros(len)),
            Kind::Int => Elements::Int(zeros(len)),
            Kind::Long => Elements::Long(zeros(len)),
            // 0.0's bits are zero.
            Kind::Float => Elements::Float(zeros(len)),
            Kind::Double => Elements::Double(zeros(len)),
            // Each element owns its own nil (`Value::nil` allocates).
            Kind::Object => Elements::Object((0..len).map(|_| UnsafeCell::new(Value::nil())).collect()),
        };
        let element_class = (kind == Kind::Object).then(|| element_class.unwrap_or_else(|| "java.lang.Object".into()));
        Array::with(elements, element_class)
    }

    /// An array of `elements`, with its header.
    fn with(mut elements: Elements, element_class: Option<String>) -> Array {
        let (data, len, kind) = match &mut elements {
            Elements::Boolean(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Boolean),
            Elements::Byte(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Byte),
            Elements::Char(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Char),
            Elements::Short(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Short),
            Elements::Int(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Int),
            Elements::Long(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Long),
            Elements::Float(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Float),
            Elements::Double(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Double),
            Elements::Object(e) => (e.as_mut_ptr() as *mut u8, e.len(), Kind::Object),
        };
        Array { data, len, kind: kind as u8, elements, element_class, slots: SpinLock::new(()) }
    }

    /// Java's class name: `[J` for `long[]`, `[Ljava.lang.String;`, and
    /// `[[J` for an array of `long[]`s.
    pub(crate) fn class_name(&self) -> String {
        match &self.element_class {
            Some(array) if array.starts_with('[') => format!("[{array}"),
            Some(class) => format!("[L{class};"),
            None => format!("[{}", self.kind().descriptor()),
        }
    }

    /// The class as Clojure 1.12 names it, with Clorus's class names: the
    /// element class and the dimensions, `long/1`, `String/1`, `long/2`.
    pub(crate) fn class_symbol(&self) -> &'static str {
        let name = self.class_name();
        let element = name.trim_start_matches('[');
        let dimensions = name.len() - element.len();
        let element = match element.strip_prefix('L').and_then(|c| c.strip_suffix(';')) {
            Some(class) => class,
            None => match element.chars().next() {
                Some('Z') => "boolean",
                Some('B') => "byte",
                Some('C') => "char",
                Some('S') => "short",
                Some('I') => "int",
                Some('J') => "long",
                Some('F') => "float",
                _ => "double",
            },
        };
        let element = clorus_syntax::classes::find(element).map_or(element, |class| class.name);
        crate::protocols::interned(format!("{element}/{dimensions}"))
    }

    /// Element `i` as a value, owned; `None` past the end.
    unsafe fn get(&self, i: usize) -> Option<*mut Value> {
        if i >= self.len() {
            return None;
        }
        Some(match self.elements() {
            Elements::Boolean(e) => Value::boolean(e[i].get()),
            Elements::Byte(e) => Value::long(e[i].get() as i64),
            Elements::Char(e) => Value::char(char_of(e[i].get())),
            Elements::Short(e) => Value::long(e[i].get() as i64),
            Elements::Int(e) => Value::long(e[i].get() as i64),
            Elements::Long(e) => Value::long(e[i].get()),
            Elements::Float(e) => Value::double(float_value(f32::from_bits(e[i].get()))),
            Elements::Double(e) => Value::double(f64::from_bits(e[i].get())),
            Elements::Object(e) => {
                let _held = self.slots.lock();
                // SAFETY: read holding `slots`, as every slot is.
                let v = unsafe { *e[i].get() };
                unsafe { clorus_retain(v) };
                v
            }
        })
    }

    /// Store `val` (already of a type the element kind accepts, see
    /// `stored`) at `i`, which is in bounds. Borrows `val`.
    unsafe fn put(&self, i: usize, val: Stored) {
        match (self.elements(), val) {
            (Elements::Boolean(e), Stored::Boolean(b)) => e[i].set(b),
            (Elements::Byte(e), Stored::Long(n)) => e[i].set(n as i8),
            (Elements::Char(e), Stored::Char(c)) => e[i].set(c as u32),
            (Elements::Short(e), Stored::Long(n)) => e[i].set(n as i16),
            (Elements::Int(e), Stored::Long(n)) => e[i].set(n as i32),
            (Elements::Long(e), Stored::Long(n)) => e[i].set(n),
            (Elements::Float(e), Stored::Double(d)) => e[i].set((d as f32).to_bits()),
            (Elements::Double(e), Stored::Double(d)) => e[i].set(d.to_bits()),
            (Elements::Object(e), Stored::Object(v)) => {
                unsafe { clorus_retain(v) };
                let old = {
                    let _held = self.slots.lock();
                    // SAFETY: replaced holding `slots`, as every slot is.
                    std::mem::replace(unsafe { &mut *e[i].get() }, v)
                };
                // Released outside the lock: freeing a value may free others.
                unsafe { clorus_release(old) };
            }
            _ => unreachable!("a stored value matches its array's kind"),
        }
    }
}

/// A value converted for an array of some kind.
#[derive(Clone, Copy)]
enum Stored {
    Boolean(bool),
    Char(char),
    Long(i64),
    Double(f64),
    Object(*mut Value),
}

/// A value's primitive kind, if it is one Clorus has (`Long`, `Double`,
/// `Character`, `Boolean`).
unsafe fn kind_of(val: *mut Value) -> Option<Kind> {
    if val.is_null() {
        return None;
    }
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Long => Some(Kind::Long),
        ValueTag::Double => Some(Kind::Double),
        ValueTag::Char => Some(Kind::Char),
        ValueTag::Bool => Some(Kind::Boolean),
        _ => None,
    }
}

/// `val` converted to `kind` as an array constructor converts the items of
/// its seq (Java's `Number.longValue()`, `intValue()`, ...): numbers narrow
/// by truncation and wrapping; chars and booleans must be ones.
unsafe fn converted(kind: Kind, val: *mut Value) -> Raises<Stored> {
    let number = |val: *mut Value| -> Raises<f64> {
        match unsafe { kind_of(val) } {
            Some(Kind::Long) => Ok(unsafe { crate::value::long_of(val) } as f64),
            Some(Kind::Double) => Ok(unsafe { (*val).as_double() }),
            _ => Err(crate::protocols::cast_error(val, "java.lang.Number")),
        }
    };
    let integral = |val: *mut Value| -> Raises<i64> {
        match unsafe { kind_of(val) } {
            Some(Kind::Long) => Ok(unsafe { crate::value::long_of(val) }),
            Some(Kind::Double) => Ok(unsafe { (*val).as_double() } as i64),
            _ => Err(crate::protocols::cast_error(val, "java.lang.Number")),
        }
    };
    Ok(match kind {
        Kind::Object => Stored::Object(val),
        Kind::Boolean => match unsafe { kind_of(val) } {
            Some(Kind::Boolean) => Stored::Boolean(unsafe { (*val).as_bool() }),
            _ => return Err(crate::protocols::cast_error(val, "java.lang.Boolean")),
        },
        Kind::Char => match unsafe { kind_of(val) } {
            Some(Kind::Char) => Stored::Char(unsafe { (*val).as_char() }),
            _ => return Err(crate::protocols::cast_error(val, "java.lang.Character")),
        },
        Kind::Long => Stored::Long(integral(val)?),
        // intValue() of a Double truncates to int first, then narrows.
        Kind::Int | Kind::Short | Kind::Byte => Stored::Long(match unsafe { kind_of(val) } {
            Some(Kind::Double) => double_to_int(unsafe { (*val).as_double() }) as i64,
            _ => integral(val)?,
        }),
        Kind::Float | Kind::Double => Stored::Double(number(val)?),
    })
}

/// `val` converted to `kind` as `aset` stores it: integral values into the
/// integral kinds, checked to fit (as Clojure's `int` is); doubles into the
/// floating kinds; a char or boolean into its own; anything into an object
/// array. As in Clojure, an integer is not stored into a float or double
/// array (`(aset d 0 3.0)`, or `aset-double`, which converts it).
unsafe fn stored(kind: Kind, val: *mut Value) -> Raises<Stored> {
    let range = |n: i64, min: i64, max: i64, name: &str| -> Raises<Stored> {
        if (min..=max).contains(&n) {
            Ok(Stored::Long(n))
        } else {
            Err(error(format!("Value out of range for {name}: {n}")))
        }
    };
    match (kind, unsafe { kind_of(val) }) {
        (Kind::Object, _) => Ok(Stored::Object(val)),
        (Kind::Boolean, Some(Kind::Boolean)) => Ok(Stored::Boolean(unsafe { (*val).as_bool() })),
        (Kind::Char, Some(Kind::Char)) => Ok(Stored::Char(unsafe { (*val).as_char() })),
        (Kind::Long, Some(Kind::Long)) => Ok(Stored::Long(unsafe { crate::value::long_of(val) })),
        // As Clojure's `aset` narrows a long into an int array: "integer
        // overflow" when it does not fit.
        (Kind::Int, Some(Kind::Long)) => {
            let n = unsafe { crate::value::long_of(val) };
            if i32::try_from(n).is_ok() {
                Ok(Stored::Long(n))
            } else {
                Err(crate::arithmetic::clorus_int_overflow())
            }
        }
        (Kind::Short, Some(Kind::Long)) => range(unsafe { crate::value::long_of(val) }, i16::MIN as i64, i16::MAX as i64, "short"),
        (Kind::Byte, Some(Kind::Long)) => range(unsafe { crate::value::long_of(val) }, i8::MIN as i64, i8::MAX as i64, "byte"),
        (Kind::Float | Kind::Double, Some(Kind::Double)) => Ok(Stored::Double(unsafe { (*val).as_double() })),
        _ => Err(type_mismatch()),
    }
}

/// `val` cast to `kind` as Clojure's `int`, `short`, `byte`, `float` and
/// `char` cast it (`RT.intCast`, ...): a number truncated and checked to
/// fit, a char code to its char. `into-array` of those types casts its
/// items so.
unsafe fn cast(kind: Kind, val: *mut Value) -> Raises<Stored> {
    let (min, max, name) = match kind {
        Kind::Int => (i32::MIN as i64, i32::MAX as i64, "int"),
        Kind::Short => (i16::MIN as i64, i16::MAX as i64, "short"),
        Kind::Byte => (i8::MIN as i64, i8::MAX as i64, "byte"),
        Kind::Char => (0, u16::MAX as i64, "char"),
        Kind::Float => {
            return match unsafe { kind_of(val) } {
                Some(Kind::Long) => Ok(Stored::Double(unsafe { crate::value::long_of(val) } as f64)),
                Some(Kind::Double) => {
                    let d = unsafe { (*val).as_double() };
                    if d.is_finite() && d.abs() > f32::MAX as f64 {
                        Err(error(format!("Value out of range for float: {d}")))
                    } else {
                        Ok(Stored::Double(d))
                    }
                }
                _ => Err(crate::protocols::cast_error(val, "java.lang.Number")),
            };
        }
        _ => return unsafe { converted(kind, val) },
    };
    let n = match unsafe { kind_of(val) } {
        Some(Kind::Long) => unsafe { crate::value::long_of(val) },
        Some(Kind::Double) => {
            let d = unsafe { (*val).as_double() };
            if d.is_nan() || d < min as f64 || d > max as f64 {
                return Err(error(format!("Value out of range for {name}: {d}")));
            }
            d as i64
        }
        Some(Kind::Char) if kind == Kind::Char => return Ok(Stored::Char(unsafe { (*val).as_char() })),
        Some(Kind::Char) => (unsafe { (*val).as_char() }) as i64,
        _ => return Err(crate::protocols::cast_error(val, "java.lang.Number")),
    };
    if !(min..=max).contains(&n) {
        return Err(error(format!("Value out of range for {name}: {n}")));
    }
    Ok(match kind {
        Kind::Char => Stored::Char(char::from_u32(n as u32).unwrap_or('\u{fffd}')),
        _ => Stored::Long(n),
    })
}

/// The array `val` is, borrowed.
pub(crate) unsafe fn array_of<'a>(val: *mut Value) -> Option<&'a Array> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Array).then(|| unsafe { &*((*val).as_ptr() as *const Array) })
}

pub(crate) unsafe fn release_array_value(val: *mut Value) {
    drop(unsafe { Box::from_raw((*val).as_ptr() as *mut Array) });
}

/// A char array of `chars`, as String's toCharArray.
pub(crate) fn char_array(chars: Vec<char>) -> *mut Value {
    // SAFETY: a char's bits in a `u32`'s cell.
    new_value(Array::with(Elements::Char(unsafe { into_cells(chars.into_iter().map(|c| c as u32).collect()) }), None))
}

/// A byte array of `bytes`, as Java's (signed) bytes.
pub(crate) fn byte_array(bytes: &[u8]) -> *mut Value {
    // SAFETY: `i8`s in their cells.
    new_value(Array::with(Elements::Byte(unsafe { into_cells(bytes.iter().map(|b| *b as i8).collect()) }), None))
}

/// `(String. bytes offset length charset)`: the text `length` bytes of the
/// byte array `bytes` from `offset` are, as Java's String constructor
/// decodes them: as UTF-8 when `charset` is nil or names it, else as
/// ISO-8859-1 or US-ASCII; bytes that are no text in it decode as U+FFFD,
/// as Java's do. Another charset is an IO error, as Java's
/// UnsupportedEncodingException is.
///
/// # Safety
///
/// Each argument is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_decode_bytes(bytes: *mut Value, offset: *mut Value, length: *mut Value, charset: *mut Value) -> *mut Value {
    let Some(all) = unsafe { array_of(bytes) }.and_then(|a| match a.elements() {
        Elements::Byte(b) => Some(b),
        _ => None,
    }) else {
        return crate::error::raise(crate::error::Kind::Cast, &format!("String. decodes a byte array, not {}", crate::error::described(bytes)));
    };
    let index = |v: *mut Value| -> Option<i64> {
        (!v.is_null() && unsafe { crate::value::tag_of(v) } == ValueTag::Long).then(|| unsafe { crate::value::long_of(v) })
    };
    let (Some(offset), Some(length)) = (index(offset), index(length)) else {
        return crate::error::raise(crate::error::Kind::Cast, "String.'s offset and length are integers");
    };
    if offset < 0 || length < 0 || offset + length > all.len() as i64 {
        return crate::error::raise(
            crate::error::Kind::Index,
            &format!("String.: {length} bytes from {offset} are outside an array of {}", all.len()),
        );
    }
    let bytes: Vec<u8> = all[offset as usize..(offset + length) as usize].iter().map(|b| b.get() as u8).collect();
    let name = if charset.is_null() || unsafe { crate::value::tag_of(charset) } == ValueTag::Nil {
        "UTF-8".to_string()
    } else {
        match unsafe { crate::string::str_of(charset) } {
            Ok(name) => name,
            Err(raised) => return raised,
        }
    };
    let text: String = match name.to_ascii_uppercase().replace('_', "-").as_str() {
        "UTF-8" | "UTF8" => String::from_utf8_lossy(&bytes).into_owned(),
        "ISO-8859-1" | "ISO8859-1" | "LATIN1" => bytes.iter().map(|b| *b as char).collect(),
        "US-ASCII" | "ASCII" => bytes.iter().map(|b| if b.is_ascii() { *b as char } else { '\u{fffd}' }).collect(),
        _ => return crate::error::raise(crate::error::Kind::Io, &format!("String. knows no charset named {name}")),
    };
    Value::string(&text)
}

/// An array of `values` (owned), of objects of `element_class`.
pub(crate) fn object_array(values: Vec<*mut Value>, element_class: &str) -> *mut Value {
    new_value(Array::with(Elements::Object(values.into_iter().map(UnsafeCell::new).collect()), Some(element_class.to_string())))
}

pub(crate) fn new_value(array: Array) -> *mut Value {
    Value::from_ptr(ValueTag::Array, Box::into_raw(Box::new(array)) as *mut u8)
}

/// The array `val` is, or Java's error for what is not one.
unsafe fn array_or_error<'a>(val: *mut Value) -> Raises<&'a Array> {
    (unsafe { array_of(val) }).ok_or_else(|| error("Argument is not an array"))
}

/// An array length: a number, truncated to an int, as Java's `intValue`.
unsafe fn index_arg(val: *mut Value) -> Raises<i64> {
    match unsafe { kind_of(val) } {
        Some(Kind::Long) => Ok(unsafe { crate::value::long_of(val) } as i32 as i64),
        Some(Kind::Double) => Ok(double_to_int(unsafe { (*val).as_double() }) as i64),
        Some(Kind::Char) => Ok(unsafe { (*val).as_char() } as i64),
        _ => Err(crate::protocols::cast_error(val, "java.lang.Number")),
    }
}

fn out_of_bounds(index: i64, len: usize) -> *mut Value {
    crate::error::index(index, len as i64)
}

/// An `aget` or `aset` index: a number as `(int x)` converts it, so one
/// beyond int's range is an error, where a length (see `index_arg`) is
/// truncated, as Clojure's are.
unsafe fn element_index(val: *mut Value) -> Raises<i64> {
    match unsafe { kind_of(val) } {
        Some(Kind::Long | Kind::Double | Kind::Char) => unsafe { crate::arithmetic::int_index(val) },
        _ => Err(crate::protocols::cast_error(val, "java.lang.Number")),
    }
}

/// An array index held in an object, as compiled array access converts
/// it: a long, or the error. Borrows `index`.
///
/// # Safety
///
/// `index` is a live value, borrowed.
#[no_mangle]
pub unsafe extern "C" fn clorus_array_index(index: *mut Value) -> *mut Value {
    match unsafe { element_index(index) } {
        Ok(i) => Value::long(i),
        Err(error) => error,
    }
}

unsafe fn checked_index(array: &Array, index: *mut Value) -> Raises<usize> {
    let i = unsafe { element_index(index) }?;
    if (0..array.len() as i64).contains(&i) {
        Ok(i as usize)
    } else {
        Err(out_of_bounds(i, array.len()))
    }
}

fn kind_arg(kind: *mut Value) -> Kind {
    unsafe { Kind::named(&crate::string::value_to_rust_string(kind)) }
}

/// An array of `kind` from `items`, converted as a constructor converts
/// them, padded with default elements to `len` when given.
unsafe fn from_items(kind: Kind, items: &[*mut Value], len: Option<usize>, element_class: Option<String>) -> Raises<Array> {
    let array = Array::zeroed(kind, len.unwrap_or(items.len()), element_class);
    for (i, &item) in items.iter().take(array.len()).enumerate() {
        unsafe { array.put(i, converted(kind, item)?) };
    }
    Ok(array)
}

unsafe fn length_arg(size: *mut Value) -> Raises<usize> {
    let n = unsafe { index_arg(size) }?;
    if n < 0 {
        Err(error(format!("negative array size: {n}")))
    } else {
        Ok(n as usize)
    }
}

unsafe fn owned_items(coll: *mut Value) -> Raises<Vec<*mut Value>> {
    unsafe { crate::interfaces::items(coll) }
}

/// `(long-array size-or-seq)` and the others: `size` default elements, or
/// the items of a seq converted to `kind` (a type name: `"long"`).
///
/// # Safety
///
/// `kind` and `size_or_seq` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_array_new(kind: *mut Value, size_or_seq: *mut Value) -> *mut Value {
    let kind = kind_arg(kind);
    // A buffer's elements, copied out under one shared borrow; converted
    // as any collection's items when the kinds differ.
    if let Some(buffer) = unsafe { crate::buffer::buffer_of(size_or_seq) }.filter(|b| b.kind() == kind) {
        return buffer.to_array().map_or_else(|e| e, new_value);
    }
    let result = if unsafe { matches!(kind_of(size_or_seq), Some(Kind::Long | Kind::Double)) } {
        (unsafe { length_arg(size_or_seq) }).map(|len| Array::zeroed(kind, len, None))
    } else {
        (unsafe { owned_items(size_or_seq) }).and_then(|items| {
            let array = unsafe { from_items(kind, &items, None, None) };
            release_all(items);
            array
        })
    };
    result.map_or_else(|e| e, new_value)
}

/// `(long-array size init-or-seq)`: `size` elements, each `init` when it
/// is a value of the kind, else the first items of a seq, then defaults.
///
/// # Safety
///
/// `kind`, `size` and `init` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_array_new_init(kind: *mut Value, size: *mut Value, init: *mut Value) -> *mut Value {
    let kind = kind_arg(kind);
    let fill = match kind {
        Kind::Object => false,
        Kind::Boolean => (unsafe { kind_of(init) }) == Some(Kind::Boolean),
        Kind::Char => (unsafe { kind_of(init) }) == Some(Kind::Char),
        _ => unsafe { matches!(kind_of(init), Some(Kind::Long | Kind::Double)) },
    };
    let result = unsafe { length_arg(size) }.and_then(|len| {
        if fill {
            let array = Array::zeroed(kind, len, None);
            let value = unsafe { converted(kind, init) }?;
            (0..len).for_each(|i| unsafe { array.put(i, value) });
            Ok(array)
        } else {
            let items = unsafe { owned_items(init) }?;
            let array = unsafe { from_items(kind, &items, Some(len), None) };
            release_all(items);
            array
        }
    });
    result.map_or_else(|e| e, new_value)
}

/// `(into-array type coll)`: an array of `type` (a primitive name, or a
/// class for an object array) of coll's items; with a nil type, an object
/// array of the first item's class, each item an instance of it.
///
/// # Safety
///
/// `class` and `coll` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_into_array(class: *mut Value, coll: *mut Value) -> *mut Value {
    let result = unsafe { owned_items(coll) }.and_then(|items| {
        let array = if unsafe { crate::interfaces::is_nil(class) } {
            let first = items.iter().copied().find(|&v| !unsafe { crate::interfaces::is_nil(v) });
            let element_class = match first {
                Some(v) => unsafe { crate::protocols::class_name(v) },
                None => "java.lang.Object".to_string(),
            };
            let mismatched = items
                .iter()
                .any(|&v| !unsafe { crate::interfaces::is_nil(v) } && unsafe { crate::protocols::class_name(v) } != element_class);
            if mismatched {
                Err(error("array element type mismatch"))
            } else {
                unsafe { from_items(Kind::Object, &items, None, Some(element_class)) }
            }
        } else {
            let name = unsafe { crate::string::value_to_rust_string(class) };
            let kind = Kind::named(&name);
            match kind {
                // As Clojure's `seqToTypedArray`: int, short, byte, float
                // and char arrays cast each item; the other primitive
                // kinds take items of their kind or one that widens to it.
                Kind::Int | Kind::Short | Kind::Byte | Kind::Float | Kind::Char => {
                    let array = Array::zeroed(kind, items.len(), None);
                    let mut result = Ok(array);
                    for (i, &item) in items.iter().enumerate() {
                        match unsafe { cast(kind, item) } {
                            Ok(value) => result.as_ref().map(|a| unsafe { a.put(i, value) }).unwrap_or(()),
                            Err(e) => {
                                result = Err(e);
                                break;
                            }
                        }
                    }
                    result
                }
                Kind::Object => unsafe { from_items(kind, &items, None, Some(host_class(&name))) },
                _ if items.iter().all(|&v| unsafe { kind_of(v) }.is_some_and(|k| k.widens_to(kind))) => {
                    unsafe { from_items(kind, &items, None, None) }
                }
                _ => Err(type_mismatch()),
            }
        };
        release_all(items);
        array
    });
    result.map_or_else(|e| e, new_value)
}

/// A class symbol's Java name: `String` is `java.lang.String`.
fn host_class(name: &str) -> String {
    if name.contains('.') {
        name.to_string()
    } else {
        format!("java.lang.{name}")
    }
}

/// `(make-array type dim)`: an array of `dim` default elements of `type`
/// (a primitive name or a class).
///
/// # Safety
///
/// `class` and `dim` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_make_array(class: *mut Value, dim: *mut Value) -> *mut Value {
    unsafe {
        let name = crate::string::value_to_rust_string(class);
        let kind = Kind::named(&name);
        let element_class = (kind == Kind::Object).then(|| host_class(&name));
        length_arg(dim).map_or_else(|e| e, |len| new_value(Array::zeroed(kind, len, element_class)))
    }
}

/// An object array of the arrays in `items`, for `make-array` of several
/// dimensions, its class that of an array of theirs (`[[J`).
///
/// # Safety
///
/// `items` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_array_of_arrays(items: *mut Value) -> *mut Value {
    unsafe {
        let result = owned_items(items).and_then(|items| {
            let element_class = items.first().and_then(|&a| array_of(a)).map(|a| a.class_name());
            let array = from_items(Kind::Object, &items, None, element_class);
            release_all(items);
            array
        });
        result.map_or_else(|e| e, new_value)
    }
}

/// `(aget array index)`: the element, owned.
///
/// # Safety
///
/// `array` and `index` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_aget(array: *mut Value, index: *mut Value) -> *mut Value {
    unsafe {
        let result = array_or_error(array).and_then(|a| {
            let i = checked_index(a, index)?;
            Ok(a.get(i).expect("an index in bounds"))
        });
        result.unwrap_or_else(|e| e)
    }
}

/// The error compiled code raises when a value it knows to be an array of
/// `kind` (a `Kind` discriminant, from a hint or the array's constructor)
/// is not one: Clojure's cast error, naming the array class (`[D`).
/// Borrows `val`.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_array_cast_error(val: *mut Value, kind: i64) -> *mut Value {
    let class = [Kind::Long, Kind::Double, Kind::Boolean, Kind::Byte, Kind::Char, Kind::Short, Kind::Int, Kind::Float]
        .into_iter()
        .find(|k| *k as i64 == kind)
        .map_or_else(|| "[Ljava.lang.Object;".to_string(), |k| format!("[{}", k.descriptor()));
    crate::protocols::cast_error(if val.is_null() { Value::nil() } else { val }, &class)
}

/// The error for `index` outside an array of `len` elements, as compiled
/// code raises it.
#[no_mangle]
pub extern "C" fn clorus_array_index_error(index: i64, len: i64) -> *mut Value {
    out_of_bounds(index, len as usize)
}

/// The error for a value an array cannot hold (a double stored into a long
/// array), as compiled code raises it: Java's `Array.set` error.
#[no_mangle]
pub extern "C" fn clorus_array_store_error() -> *mut Value {
    type_mismatch()
}

/// `(aset array index val)`: stores val, converted as `stored` does, and
/// returns it. Borrows its arguments.
///
/// # Safety
///
/// `array`, `index` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_aset(array: *mut Value, index: *mut Value, val: *mut Value) -> *mut Value {
    unsafe {
        let result = array_or_error(array).and_then(|a| {
            let i = checked_index(a, index)?;
            a.put(i, stored(a.kind(), val)?);
            Ok(crate::interfaces::retained(val))
        });
        result.unwrap_or_else(|e| e)
    }
}

/// `(aset-long array index val)` and the others: val, already converted to
/// the setter's kind (`kind`, a type name), stored if that kind widens to
/// the array's, as Java's `Array.setLong`.
///
/// # Safety
///
/// `kind`, `array`, `index` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_aset_kind(kind: *mut Value, array: *mut Value, index: *mut Value, val: *mut Value) -> *mut Value {
    let kind = kind_arg(kind);
    let result = unsafe { array_or_error(array) }.and_then(|a| {
        let i = unsafe { checked_index(a, index) }?;
        if !kind.widens_to(a.kind()) {
            return Err(type_mismatch());
        }
        unsafe { a.put(i, converted(a.kind(), val)?) };
        Ok(unsafe { crate::interfaces::retained(val) })
    });
    result.unwrap_or_else(|e| e)
}

/// `(alength array)`.
///
/// # Safety
///
/// `array` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_alength(array: *mut Value) -> *mut Value {
    unsafe { array_or_error(array).map_or_else(|e| e, |a| Value::long(a.len() as i64)) }
}

/// `(aclone array)`: a new array with the same elements.
///
/// # Safety
///
/// `array` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_aclone(array: *mut Value) -> *mut Value {
    let result = unsafe { array_or_error(array) }.map(|a| {
        let elements = match a.elements() {
            Elements::Boolean(e) => Elements::Boolean(copied(e)),
            Elements::Byte(e) => Elements::Byte(copied(e)),
            Elements::Char(e) => Elements::Char(copied(e)),
            Elements::Short(e) => Elements::Short(copied(e)),
            Elements::Int(e) => Elements::Int(copied(e)),
            Elements::Long(e) => Elements::Long(copied(e)),
            Elements::Float(e) => Elements::Float(copied(e)),
            Elements::Double(e) => Elements::Double(copied(e)),
            Elements::Object(e) => {
                let _held = a.slots.lock();
                // SAFETY: read holding `slots`, as every slot is.
                Elements::Object(e.iter().map(|slot| {
                    let v = unsafe { *slot.get() };
                    unsafe { clorus_retain(v) };
                    UnsafeCell::new(v)
                }).collect())
            }
        };
        new_value(Array::with(elements, a.element_class.clone()))
    });
    result.unwrap_or_else(|e| e)
}

/// `(longs x)`, `(bytes? x)` and the others ask for this: the name of an
/// array's element type (`"long"`, `"java.lang.Object"`), or nil for what
/// is not an array.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_array_kind(x: *mut Value) -> *mut Value {
    unsafe {
        match array_of(x) {
            Some(a) => Value::string(a.element_class.as_deref().unwrap_or(a.kind().name())),
            None => Value::nil(),
        }
    }
}

pub(crate) static ARRAY: ArrayType = ArrayType;

/// What an array is to Clojure's `RT`: it counts, has items by index and
/// as a seq, and `get` looks up an index; but it is none of Clojure's
/// collection interfaces (`counted?`, `coll?` and `sequential?` are false).
pub(crate) struct ArrayType;

unsafe fn array(this: *mut Value) -> &'static Array {
    (unsafe { array_of(this) }).expect("an array")
}

impl ValueType for ArrayType {
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
}

impl Seqable for ArrayType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        let a = unsafe { array(this) };
        if a.len() == 0 {
            return Ok(Value::nil());
        }
        let items: Vec<*mut Value> = (0..a.len()).map(|i| unsafe { a.get(i) }.expect("in bounds")).collect();
        let seq = unsafe { crate::interfaces::list_seq(&items) };
        release_all(items);
        Ok(seq)
    }
}

impl Counted for ArrayType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { array(this) }.len() as i64)
    }
}

impl Indexed for ArrayType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        let a = unsafe { array(this) };
        if index < 0 {
            return Ok(None);
        }
        Ok(unsafe { a.get(index as usize) })
    }
}

impl ILookup for ArrayType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        match unsafe { kind_of(key) } {
            Some(Kind::Long) if unsafe { crate::value::long_of(key) } >= 0 => Ok(unsafe { array(this).get(crate::value::long_of(key) as usize) }),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bridge_names_each_element_kind_as_the_runtime_does() {
        use clorus_interop::ArrayElement as E;
        for (kind, element) in [
            (Kind::Boolean, E::Boolean),
            (Kind::Byte, E::Byte),
            (Kind::Char, E::Char),
            (Kind::Short, E::Short),
            (Kind::Int, E::Int),
            (Kind::Long, E::Long),
            (Kind::Float, E::Float),
            (Kind::Double, E::Double),
        ] {
            assert_eq!(kind as u8 as u32, element as u32, "{kind:?}");
        }
    }

    #[test]
    fn primitive_arrays_store_unboxed_and_convert_as_java() {
        let kind = Value::string("int");
        let items = unsafe { crate::interfaces::list_seq(&[Value::long(3_000_000_000), Value::double(2.9)]) };
        let array = unsafe { clorus_array_new(kind, items) };
        let a = unsafe { array_of(array) }.unwrap();
        assert_eq!(a.kind(), Kind::Int);
        assert!(matches!(a.elements(), Elements::Int(e) if e.iter().map(Cell::get).collect::<Vec<_>>() == [-1_294_967_296, 2]));
        let overflow = unsafe { clorus_aset(array, Value::long(0), Value::long(3_000_000_000)) };
        unsafe { assert_eq!(crate::value::tag_of(overflow), ValueTag::Exception); }
        unsafe { clorus_release(array) };
    }

    #[test]
    fn widening_follows_java() {
        assert!(Kind::Int.widens_to(Kind::Long));
        assert!(Kind::Long.widens_to(Kind::Double));
        assert!(Kind::Char.widens_to(Kind::Int));
        assert!(!Kind::Long.widens_to(Kind::Int));
        assert!(!Kind::Double.widens_to(Kind::Long));
        assert!(!Kind::Byte.widens_to(Kind::Char));
    }
}

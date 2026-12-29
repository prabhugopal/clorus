//! Hashing, as Clojure's `hasheq`: every value hashes to the same 32-bit
//! int Clojure gives it (`clojure.lang.Murmur3`, `Util.hasheq`). Equal
//! values hash equally, `(hash x)` returns Clojure's number, and the hash
//! tries of maps and sets, shaped as Clojure's, iterate in Clojure's order.

use crate::value::{Value, ValueTag};

const C1: i32 = 0xcc9e2d51_u32 as i32;
const C2: i32 = 0x1b873593_u32 as i32;
/// The golden-ratio constant of Clojure's `Util.hashCombine` and keywords.
const GOLDEN: i32 = 0x9e3779b9_u32 as i32;

fn mix_k1(k1: i32) -> i32 {
    k1.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2)
}

fn mix_h1(h1: i32, k1: i32) -> i32 {
    (h1 ^ k1).rotate_left(13).wrapping_mul(5).wrapping_add(0xe6546b64_u32 as i32)
}

/// Murmur3's finalization: force every bit of the hash to avalanche.
fn fmix(h1: i32, length: i32) -> i32 {
    let mut h = h1 ^ length;
    h ^= ((h as u32) >> 16) as i32;
    h = h.wrapping_mul(0x85ebca6b_u32 as i32);
    h ^= ((h as u32) >> 13) as i32;
    h = h.wrapping_mul(0xc2b2ae35_u32 as i32);
    h ^ ((h as u32) >> 16) as i32
}

/// `Murmur3.hashInt`.
pub fn hash_int(input: i32) -> i32 {
    if input == 0 {
        return 0;
    }
    fmix(mix_h1(0, mix_k1(input)), 4)
}

/// `Murmur3.hashLong`.
pub fn hash_long(input: i64) -> i32 {
    if input == 0 {
        return 0;
    }
    let h1 = mix_h1(0, mix_k1(input as i32));
    let h1 = mix_h1(h1, mix_k1(((input as u64) >> 32) as i32));
    fmix(h1, 8)
}

/// `Murmur3.hashUnencodedChars`: over the string's UTF-16 code units, as
/// the JVM stores strings.
fn hash_unencoded_chars(s: &str) -> i32 {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut h1 = 0;
    for pair in units.as_chunks::<2>().0 {
        h1 = mix_h1(h1, mix_k1(pair[0] as i32 | (pair[1] as i32) << 16));
    }
    if let [.., last] = units.as_slice() {
        if units.len() % 2 == 1 {
            h1 ^= mix_k1(*last as i32);
        }
    }
    fmix(h1, 2 * units.len() as i32)
}

/// `String.hashCode`.
pub(crate) fn java_string_hash(s: &str) -> i32 {
    s.encode_utf16().fold(0i32, |h, unit| h.wrapping_mul(31).wrapping_add(unit as i32))
}

/// `Murmur3.mixCollHash`: a collection's hash from its elements' combined
/// hash and its count.
fn mix_coll_hash(hash: i32, count: i32) -> i32 {
    fmix(mix_h1(0, mix_k1(hash)), count)
}

/// `Util.hashCombine`.
fn hash_combine(seed: i32, hash: i32) -> i32 {
    seed ^ hash.wrapping_add(GOLDEN).wrapping_add(seed << 6).wrapping_add(seed >> 2)
}

/// A symbol's hash from its qualified name (`ns/name` or `name`), as
/// `Symbol.hasheq`.
fn symbol_hash(qualified: &str) -> i32 {
    let (ns, name) = match qualified.find('/') {
        Some(i) if qualified != "/" => (Some(&qualified[..i]), &qualified[i + 1..]),
        _ => (None, qualified),
    };
    hash_combine(hash_unencoded_chars(name), ns.map_or(0, java_string_hash))
}

/// The hash of a sequential collection, from its elements' hashes in order
/// (`Murmur3.hashOrdered`): lists, vectors and seqs that are `=` hash alike.
#[derive(Clone, Copy)]
pub(crate) struct Ordered {
    hash: i32,
    count: i32,
}

impl Ordered {
    pub(crate) fn new() -> Self {
        Ordered { hash: 1, count: 0 }
    }

    pub(crate) fn add(&mut self, element: *mut Value) {
        self.hash = self.hash.wrapping_mul(31).wrapping_add(hasheq(element));
        self.count += 1;
    }

    pub(crate) fn finish(self) -> i32 {
        mix_coll_hash(self.hash, self.count)
    }
}

/// The hash of a set or map, from its elements' hashes in any order
/// (`Murmur3.hashUnordered`).
fn unordered(hashes: impl Iterator<Item = i32>) -> i32 {
    let (sum, count) = hashes.fold((0i32, 0i32), |(sum, n), h| (sum.wrapping_add(h), n + 1));
    mix_coll_hash(sum, count)
}

/// A value hashed by identity: its address, folded to 32 bits.
pub(crate) fn identity_hash(ptr: *mut u8) -> i32 {
    let p = ptr as u64;
    (p ^ (p >> 32)) as i32
}

/// `x`'s hash, as Clojure's `(hash x)`. Borrows `val`.
pub(crate) fn hasheq(val: *mut Value) -> i32 {
    if val.is_null() {
        return 0;
    }
    {
        match unsafe { crate::value::header_of(val) }.tag() {
            ValueTag::Nil => 0,
            // As its map form, to which it is equal.
            ValueTag::Record => unsafe { crate::record::with_map_form(val, |form| Ok(hasheq(form))) }.unwrap_or(0),
            // `Boolean.hashCode`.
            ValueTag::Bool => {
                if unsafe { (*val).as_bool() } {
                    1231
                } else {
                    1237
                }
            }
            ValueTag::Long => hash_long(unsafe { crate::value::long_of(val) }),
            ValueTag::BigInt | ValueTag::Ratio => unsafe { crate::bignum::hasheq(val) },
            ValueTag::Decimal => (unsafe { crate::decimal::as_decimal(val) }).hasheq(),
            // `Double.hashCode`; -0.0 hashes as 0.0, to which it is equal.
            ValueTag::Double => {
                let d = unsafe { (*val).as_double() };
                if d == 0.0 {
                    return 0;
                }
                let bits = if d.is_nan() { 0x7ff8_0000_0000_0000 } else { d.to_bits() };
                (bits ^ (bits >> 32)) as i32
            }
            ValueTag::String => hash_int(java_string_hash(unsafe { (*val).as_string() })),
            ValueTag::Char => (unsafe { (*val).as_char() }) as i32,
            ValueTag::Keyword => symbol_hash(unsafe { (*val).as_keyword() }).wrapping_add(GOLDEN),
            ValueTag::Symbol => symbol_hash(unsafe { (*val).as_symbol() }),
            ValueTag::Vector => {
                let vec_ptr = unsafe { (*val).as_ptr() } as *mut crate::vector::PersistentVector;
                let mut hash = Ordered::new();
                for i in 0..unsafe { (*vec_ptr).count() } {
                    let elem = unsafe { crate::vector::PersistentVector::nth(vec_ptr, i) };
                    hash.add(elem);
                    unsafe { crate::value::clorus_release(elem) };
                }
                hash.finish()
            }
            ValueTag::List => unsafe { crate::list::list_hash((*val).as_ptr() as *mut crate::list::PersistentList) },
            ValueTag::LazySeq
            | ValueTag::SeqNode
            | ValueTag::VectorSeq
            | ValueTag::Range
            | ValueTag::ChunkedCons
            | ValueTag::NativeSeq => unsafe { hash_sequential(val) },
            ValueTag::HashMap => {
                let map_ptr = unsafe { (*val).as_ptr() } as *mut crate::map::ClorusHashMap;
                // Each entry hashes as the vector [k v].
                let entries = unsafe { (*map_ptr).entries_iter() }.into_iter().map(|(k, v)| {
                    let mut entry = Ordered::new();
                    entry.add(k);
                    entry.add(v);
                    entry.finish()
                });
                let hash = unordered(entries);
                match unsafe { (*map_ptr).type_info() } {
                    // A record's hash includes its type's, as Clojure's.
                    Some(t) if t.kind == crate::map::TypeKind::Record => hash ^ symbol_hash(&t.name),
                    _ => hash,
                }
            }
            ValueTag::HashSet => {
                let set_ptr = unsafe { (*val).as_ptr() } as *mut crate::set::ClorusHashSet;
                unordered(unsafe { (*set_ptr).values() }.iter().map(|v| hasheq(*v)))
            }
            ValueTag::Atom | ValueTag::Ref | ValueTag::Agent | ValueTag::Channel |
            ValueTag::Function | ValueTag::MultiArityFunction | ValueTag::Var |
            ValueTag::Regex | ValueTag::Deferred
            | ValueTag::Namespace | ValueTag::Writer | ValueTag::Transient | ValueTag::Array | ValueTag::Reader
            | ValueTag::Chunk | ValueTag::ChunkBuffer => identity_hash(unsafe { (*val).as_ptr() }),
            ValueTag::Exception => hash_combine(0xEC7E_0001_u32 as i32, hasheq(unsafe { (*val).as_exception_payload() })),
            // Java's hashCode, as Clojure's hash gives for them.
            ValueTag::Uuid => crate::instant::uuid_hash(unsafe { (*val).as_uuid() }),
            ValueTag::Inst => crate::instant::inst_hash(unsafe { (*val).as_inst() }),
            ValueTag::Host => (unsafe { crate::host::host_of(val) })
                .and_then(|object| object.hash())
                .unwrap_or_else(|| identity_hash(unsafe { (*val).as_ptr() })),
        }
    }
}

/// `x`'s Java `hashCode`, as Clojure's `Util.hash` gives it (`hash-combine`
/// combines with it): unlike `hasheq`, a long is `(int)(v ^ v >>> 32)`,
/// sequences combine items as `31 * h + item`, maps sum `key ^ value`.
/// Realizes a lazy seq, raising what realizing it raises.
pub(crate) unsafe fn java_hash(val: *mut Value) -> crate::interfaces::Raises<i32> {
    if val.is_null() {
        return Ok(0);
    }
    let folded = |bits: u64| (bits ^ (bits >> 32)) as i32;
    let symbol_code = |qualified: &str| {
        let (ns, name) = match qualified.find('/') {
            Some(i) if qualified != "/" => (Some(&qualified[..i]), &qualified[i + 1..]),
            _ => (None, qualified),
        };
        hash_combine(java_string_hash(name), ns.map_or(0, java_string_hash))
    };
    Ok(match unsafe { crate::value::header_of(val) }.tag() {
        ValueTag::Nil => 0,
        ValueTag::Record => return unsafe { crate::record::with_map_form(val, |form| java_hash(form)) },
        ValueTag::Bool => {
            if unsafe { (*val).as_bool() } {
                1231
            } else {
                1237
            }
        }
        ValueTag::Long => folded(unsafe { crate::value::long_of(val) } as u64),
        ValueTag::BigInt | ValueTag::Ratio => unsafe { crate::bignum::java_hash(val) },
        ValueTag::Decimal => (unsafe { crate::decimal::as_decimal(val) }).java_hash(),
        ValueTag::Double => {
            let d = unsafe { (*val).as_double() };
            folded(if d.is_nan() { 0x7ff8_0000_0000_0000 } else { d.to_bits() })
        }
        ValueTag::String => java_string_hash(unsafe { (*val).as_string() }),
        ValueTag::Char => (unsafe { (*val).as_char() }) as i32,
        ValueTag::Keyword => symbol_code(unsafe { (*val).as_keyword() }).wrapping_add(GOLDEN),
        ValueTag::Symbol => symbol_code(unsafe { (*val).as_symbol() }),
        tag if tag == ValueTag::Vector || tag.is_seq() => {
            let items = unsafe { crate::interfaces::items(val) }?;
            let mut hash = 1_i32;
            let mut failed = None;
            for &item in &items {
                if failed.is_none() {
                    match unsafe { java_hash(item) } {
                        Ok(h) => hash = hash.wrapping_mul(31).wrapping_add(h),
                        Err(e) => failed = Some(e),
                    }
                }
                unsafe { crate::value::clorus_release(item) };
            }
            match failed {
                Some(e) => return Err(e),
                None => hash,
            }
        }
        ValueTag::HashMap if !unsafe { crate::map::is_object(val) } => {
            let map_ptr = unsafe { (*val).as_ptr() } as *mut crate::map::ClorusHashMap;
            let mut sum = 0_i32;
            for (k, v) in unsafe { (*map_ptr).entries_iter() } {
                sum = sum.wrapping_add(unsafe { java_hash(k) }? ^ unsafe { java_hash(v) }?);
            }
            sum
        }
        ValueTag::HashSet => {
            let set_ptr = unsafe { (*val).as_ptr() } as *mut crate::set::ClorusHashSet;
            let mut sum = 0_i32;
            for &v in unsafe { (*set_ptr).values() }.iter() {
                sum = sum.wrapping_add(unsafe { java_hash(v) }?);
            }
            sum
        }
        // Everything else hashes as Java's Object: by identity.
        _ => identity_hash(unsafe { (*val).as_ptr() }),
    })
}

/// A long argument as Java's `int`: its low 32 bits.
unsafe fn int_of(val: *mut Value) -> crate::interfaces::Raises<i32> {
    if !val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Long {
        Ok(unsafe { crate::value::long_of(val) } as i32)
    } else {
        Err(crate::protocols::cast_error(val, "java.lang.Number"))
    }
}

fn long_or_raised(result: crate::interfaces::Raises<i32>) -> *mut Value {
    result.map_or_else(|e| e, |h| Value::long(h as i64))
}

/// `(hash-ordered-coll coll)`: `Murmur3.hashOrdered` of coll's items.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_hash_ordered_coll(coll: *mut Value) -> *mut Value {
    long_or_raised(unsafe {
        crate::interfaces::items(coll).map(|items| {
            let mut hash = Ordered::new();
            for &item in &items {
                hash.add(item);
                crate::value::clorus_release(item);
            }
            hash.finish()
        })
    })
}

/// `(hash-unordered-coll coll)`: `Murmur3.hashUnordered` of coll's items.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_hash_unordered_coll(coll: *mut Value) -> *mut Value {
    long_or_raised(unsafe {
        crate::interfaces::items(coll).map(|items| {
            let hash = unordered(items.iter().map(|&item| hasheq(item)));
            crate::value::release_all(items);
            hash
        })
    })
}

/// `(mix-collection-hash hash-basis count)`: `Murmur3.mixCollHash`.
///
/// # Safety
///
/// `basis` and `count` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_mix_collection_hash(basis: *mut Value, count: *mut Value) -> *mut Value {
    long_or_raised(unsafe { int_of(basis).and_then(|b| int_of(count).map(|n| mix_coll_hash(b, n))) })
}

/// `(hash-combine seed x)`: `Util.hashCombine(seed, Util.hash(x))`.
///
/// # Safety
///
/// `seed` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_hash_combine(seed: *mut Value, x: *mut Value) -> *mut Value {
    long_or_raised(unsafe { int_of(seed).and_then(|s| java_hash(x).map(|h| hash_combine(s, h))) })
}

/// `(hash x)`. Borrows its argument.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_hash_value(val: *mut Value) -> *mut Value {
    Value::long(hasheq(val) as i64)
}

/// `x`'s hash as the hash tries index it: Clojure's 32 bits, zero-extended.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_hash(val: *mut Value) -> u64 {
    hasheq(val) as u32 as u64
}

/// Exact ordered hash across general sequence values.
///
/// The absence of a bound is intentional: an arbitrary bound would give equal
/// finite sequences different hashes after the cut-off and violate hash-map
/// correctness. Hashing an unbounded sequence therefore has the same
/// non-termination contract as Clojure.
unsafe fn hash_sequential(value: *mut Value) -> i32 {
    let mut current = unsafe { crate::collections::clorus_seq(value) };
    let mut hash = Ordered::new();

    loop {
        if unsafe { crate::value::clorus_is_exception(current) } {
            let result = hasheq(current);
            unsafe { crate::value::clorus_release(current) };
            return result;
        }
        if current.is_null() || unsafe { crate::value::tag_of(current) } == ValueTag::Nil {
            if !current.is_null() {
                unsafe { crate::value::clorus_release(current) };
            }
            return hash.finish();
        }

        let element = unsafe { crate::collections::clorus_first(current) };
        hash.add(element);
        unsafe { crate::value::clorus_release(element) };

        let rest = unsafe { crate::collections::clorus_rest(current) };
        unsafe { crate::value::clorus_release(current) };
        current = unsafe { crate::collections::clorus_seq(rest) };
        unsafe { crate::value::clorus_release(rest) };
    }
}

//! The answers dispatch looks up by name, remembered for each kind of value:
//! which function implements a protocol method for a type, whether a value
//! is an `instance?` of a class, whether it satisfies a protocol. Each
//! answer depends only on the question's key, the value's type, and the
//! types and extensions defined, so it is kept per thread under those, as a
//! JVM call site caches the method it found for a class.
//!
//! A key is the text of a name that lives as long as the program: a
//! `&'static str`, or a literal's or keyword's text. A type is the identity
//! `type_id` gives. Anything that could change an answer (extending a
//! protocol, defining a class, freeing a type) calls `invalidate`, which
//! moves the generation every entry was made under: an entry of an older
//! generation is never used.

use crate::value::{Value, ValueTag};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// Forget every answer: something they depend on changed.
pub(crate) fn invalidate() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// What a question asks, so equal keys of different questions do not meet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    /// The implementation of a method key.
    Implementation = 1,
    /// Whether the value is an instance of a class name.
    InstanceOf = 2,
    /// Whether the value satisfies a protocol name.
    Satisfies = 3,
}

#[derive(Clone, Copy)]
struct Entry {
    question: u8,
    key_ptr: usize,
    key_len: usize,
    ty: usize,
    generation: u64,
    answer: usize,
}

const EMPTY: Entry = Entry { question: 0, key_ptr: 0, key_len: 0, ty: 0, generation: 0, answer: 0 };
const ENTRIES: usize = 1024;

thread_local! {
    static CACHE: [Cell<Entry>; ENTRIES] = const { [const { Cell::new(EMPTY) }; ENTRIES] };
}

/// The answer to `question` about `key` for values of type `ty`, as
/// `compute` gives it: remembered, so later calls skip `compute` until
/// something invalidates it. `key` must live as long as the program.
pub(crate) fn answer(question: Question, key: &'static str, ty: usize, compute: impl FnOnce() -> usize) -> usize {
    let generation = GENERATION.load(Ordering::Acquire);
    let key_ptr = key.as_ptr() as usize;
    let index = (key_ptr.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ty.wrapping_mul(0xC2B2_AE3D_27D4_EB4F) ^ question as usize)
        .rotate_left(17)
        % ENTRIES;
    let hit = CACHE.try_with(|cache| {
        let entry = cache[index].get();
        (entry.generation == generation
            && entry.question == question as u8
            && entry.key_ptr == key_ptr
            && entry.key_len == key.len()
            && entry.ty == ty)
            .then_some(entry.answer)
    });
    if let Ok(Some(answer)) = hit {
        return answer;
    }
    let answer = compute();
    let _ = CACHE.try_with(|cache| {
        cache[index].set(Entry { question: question as u8, key_ptr, key_len: key.len(), ty, generation, answer })
    });
    answer
}

/// The text of `val` when it is a name that lives as long as the program: a
/// string literal, an interned symbol or a keyword. None for any other
/// value, whose text may be freed and its memory reused.
pub(crate) unsafe fn permanent_text(val: *mut Value) -> Option<&'static str> {
    if val.is_null() {
        return None;
    }
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::String if unsafe { crate::value::header_of(val) }.is_literal() => Some(unsafe { &*((*val).as_string() as *const str) }),
        ValueTag::Symbol if unsafe { crate::value::header_of(val) }.is_literal() => Some(unsafe { &*((*val).as_symbol() as *const str) }),
        ValueTag::Keyword => Some(unsafe { &*((*val).as_keyword() as *const str) }),
        _ => None,
    }
}

/// The identity of `val`'s type: its record's, type's or reify's type, or
/// its class. Two values of the same type have the same identity; a freed
/// type's may be reused, which `invalidate` covers.
pub(crate) unsafe fn type_id(val: *mut Value) -> usize {
    if let Some(info) = unsafe { crate::protocols::type_info(val) } {
        return info as *const _ as usize;
    }
    match unsafe { crate::protocols::class_head(val) } {
        crate::protocols::Head::Name(class) => class.as_ptr() as usize,
        crate::protocols::Head::Fixed(chain) => chain[0].as_ptr() as usize,
        crate::protocols::Head::Chain(chain) => chain[0].as_ptr() as usize,
    }
}

//! Function runtime support for Clorus
//!
//! Functions are first-class values that can capture their environment (closures).
//! They are represented as FunctionData structures with optional captured values.

// The C ABI that compiled code calls: these exports take raw value pointers
// but are not yet marked `unsafe`. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::value::Value;

/// Calling convention used by a function value.
///
/// `Legacy` remains available for native runtime callbacks which expose a
/// fixed Rust/C ABI. Compiler-generated Clorus functions use `CallFrame`, a
/// single stable ABI which carries the complete argument array and count.
/// Keeping the distinction explicit prevents an unsafe transmute from
/// treating a native callback as generated code (or vice versa).
const CALL_CONVENTION_LEGACY: u8 = 0;
const CALL_CONVENTION_FRAME: u8 = 1;

#[inline]
/// A failed call raises, as in Clojure; it never yields nil.
fn call_error(kind: crate::error::Kind, message: String) -> *mut Value {
    crate::error::raise(kind, &message)
}

/// The error a call of the var `var` (or of the function named by the C
/// string `name`, when `var` is null) with `arg_count` arguments raises
/// when the function has no arity for that many, as Clojure's
/// ArityException: "Wrong number of args (n) passed to: ns/name".
#[no_mangle]
pub extern "C" fn clorus_arity_error(var: *mut Value, name: *const std::os::raw::c_char, arg_count: i32) -> *mut Value {
    let name = unsafe {
        if !var.is_null() && crate::value::tag_of(var) == crate::value::ValueTag::Var {
            (*crate::var::clorus_value_as_var(var)).name.clone()
        } else {
            std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned()
        }
    };
    call_error(crate::error::Kind::Arity, format!("Wrong number of args ({arg_count}) passed to: {name}"))
}

/// Whether an arity, as functions encode it (`n` for exactly n arguments,
/// `-(n + 1)` for n or more), takes `arg_count` arguments.
fn arity_takes(encoded: i32, arg_count: i32) -> bool {
    if encoded >= 0 {
        encoded == arg_count
    } else {
        arg_count >= -encoded - 1
    }
}

/// Whether the function `value` has an arity for `arg_count` arguments;
/// true for anything else called as a function, which checks its own.
unsafe fn takes(value: *mut Value, arg_count: i32) -> bool {
    match crate::value::tag_of(value) {
        crate::value::ValueTag::Function => arity_takes((*(*value).as_function()).arity, arg_count),
        crate::value::ValueTag::MultiArityFunction => {
            let data = (*value).as_multi_arity_function();
            let variants = data.offset(1) as *const ArityVariant;
            (0..(*data).arity_count).any(|i| arity_takes((*variants.offset(i as isize)).arity, arg_count))
        }
        _ => true,
    }
}

fn wrong_arg_count(arg_count: i32) -> *mut Value {
    call_error(crate::error::Kind::Arity, format!("Wrong number of args ({arg_count}) passed to function"))
}

/// Whether `value` can be called, as Clojure's `ifn?`: functions, vars,
/// maps, sets, vectors, keywords, symbols and transients, and instances of
/// types that implement `invoke`. The calls `invoke_value` makes are
/// exactly these.
pub fn is_ifn(value: *mut Value) -> bool {
    use crate::value::ValueTag;
    if value.is_null() {
        return false;
    }
    match unsafe { crate::value::tag_of(value) } {
        ValueTag::Function | ValueTag::MultiArityFunction | ValueTag::Var => true,
        ValueTag::HashMap => unsafe { crate::protocols::type_info(value) }.is_none_or(|info| !info.invoke.is_null()),
        ValueTag::HashSet | ValueTag::Vector | ValueTag::Keyword | ValueTag::Symbol | ValueTag::Transient => true,
        _ => false,
    }
}

/// `(ifn? x)`. Borrows its argument.
#[no_mangle]
pub extern "C" fn clorus_ifn(value: *mut Value) -> *mut Value {
    Value::boolean(is_ifn(value))
}

/// Whether the function value `f` has an arity taking `n` arguments.
unsafe fn accepts(f: *mut Value, n: i32) -> bool {
    use crate::value::ValueTag;
    // A fixed arity takes exactly its count; a variadic one, encoded as
    // -(fixed + 1), takes at least its fixed count.
    let fits = |arity: i32| if arity >= 0 { arity == n } else { n >= -arity - 1 };
    match crate::value::tag_of(f) {
        ValueTag::Function => fits((*(*f).as_function()).arity),
        ValueTag::MultiArityFunction => {
            let data = (*f).as_multi_arity_function();
            let variants = data.offset(1) as *const ArityVariant;
            (0..(*data).arity_count as isize).any(|i| fits((*variants.offset(i)).arity))
        }
        _ => true,
    }
}

/// Maps, sets, vectors, keywords and symbols are functions, as in Clojure:
/// `({:a 1} :a)`, `(#{1} 1)`, `([10 20] 1)`, `(:a m)`, `('a m)`, and the
/// two-argument not-found forms for maps, keywords and symbols. Returns
/// `None` for values that are not callable.
unsafe fn invoke_value(
    target: *mut Value,
    tag: crate::value::ValueTag,
    args: *const *mut Value,
    arg_count: i32,
) -> Option<*mut Value> {
    use crate::collections::{clorus_get, clorus_get_or};
    use crate::value::ValueTag;
    if let Some(object) = crate::host::host_of(target) {
        let args: Vec<*mut Value> = (0..arg_count as isize).map(|i| *args.offset(i)).collect();
        return object.invoke(&args);
    }
    if tag == ValueTag::Transient {
        // Called as the collection it currently is, as Clojure's.
        return Some(match crate::transient::contents(target) {
            Ok(inner) => {
                let result = clorus_function_call(inner, args, arg_count);
                crate::value::clorus_release(inner);
                result
            }
            Err(exception) => exception,
        });
    }
    let arg = |i: isize| *args.offset(i);
    let wrong = |what: &str| {
        call_error(crate::error::Kind::Arity, format!("Wrong number of args ({arg_count}) passed to: {what}"))
    };
    Some(match tag {
        ValueTag::HashMap if crate::protocols::type_info(target).is_some() => {
            // An instance of a type: callable only through its `invoke`,
            // which takes the instance first.
            let info = crate::protocols::type_info(target)?;
            let invoke = info.invoke;
            if invoke.is_null() {
                return None;
            }
            if !accepts(invoke, arg_count + 1) {
                return Some(wrong(&info.name));
            }
            let mut with_self = Vec::with_capacity(arg_count as usize + 1);
            with_self.push(target);
            with_self.extend((0..arg_count as isize).map(arg));
            clorus_function_call(invoke, with_self.as_ptr(), with_self.len() as i32)
        }
        ValueTag::HashMap => match arg_count {
            1 => clorus_get(target, arg(0)),
            2 => clorus_get_or(target, arg(0), arg(1)),
            _ => wrong("map"),
        },
        ValueTag::HashSet => match arg_count {
            1 => clorus_get(target, arg(0)),
            _ => wrong("set"),
        },
        ValueTag::Vector => match arg_count {
            1 => {
                let key = arg(0);
                if key.is_null() || crate::value::tag_of(key) != ValueTag::Long {
                    return Some(call_error(crate::error::Kind::IllegalArgument, "Key must be integer".to_string()));
                }
                let index = crate::value::long_of(key);
                let count = crate::collections::clorus_count(target);
                if index < 0 || index >= count {
                    return Some(crate::error::index(index, count));
                }
                crate::collections::clorus_nth(target, index)
            }
            _ => wrong("vector"),
        },
        ValueTag::Keyword | ValueTag::Symbol => match arg_count {
            1 => clorus_get(arg(0), target),
            2 => clorus_get_or(arg(0), target, arg(1)),
            _ => wrong(&crate::string::value_to_pr_string(target)),
        },
        _ => return None,
    })
}

/// Whether `val` is a function that captures no values: a top-level `fn`
/// or `defn`, whose whole state is its code. Borrows `val`.
pub(crate) unsafe fn captures_nothing(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    match crate::value::tag_of(val) {
        crate::value::ValueTag::Function => (*(*val).as_function()).env_size == 0,
        crate::value::ValueTag::MultiArityFunction => (*(*val).as_multi_arity_function()).env_size == 0,
        _ => false,
    }
}

/// Function data structure
/// Contains function pointer and captured environment
#[repr(C)]
pub struct FunctionData {
    /// Function pointer (to LLVM-generated code)
    pub func_ptr: *const u8,
    /// Arity (number of parameters)
    pub arity: i32,
    /// ABI expected by `func_ptr`; see the calling-convention constants above.
    call_convention: u8,
    /// Explicit padding keeps the trailing captured-value array naturally
    /// aligned on every supported target.
    _padding: [u8; 3],
    /// Number of captured environment values
    env_size: u32,
    // Following this struct in memory is an array of *mut Value (captured environment)
    // Array is allocated inline after the struct: [*mut Value; env_size]
}

/// Multi-arity function variant
#[repr(C)]
pub struct ArityVariant {
    /// Number of parameters for this arity
    pub arity: i32,
    /// Function pointer for this arity
    pub func_ptr: *const u8,
}

/// Multi-arity function data structure
/// Stores multiple arity variants that share the same environment
#[repr(C)]
pub struct MultiArityFunctionData {
    /// Number of arity variants
    pub arity_count: u32,
    /// Number of captured environment values (shared across all arities)
    pub env_size: u32,
    /// ABI shared by every function pointer in the variants array.
    call_convention: u8,
    // The variants contain pointers and therefore require 8-byte alignment.
    // Keep this header exactly 16 bytes so `ptr.offset(1)` is aligned even
    // though the header itself has no pointer field.
    _padding: [u8; 7],
    // Following this struct in memory:
    // 1. Array of ArityVariant: [ArityVariant; arity_count]
    // 2. Array of captured values: [*mut Value; env_size]
}

impl FunctionData {
    /// Get the environment size
    pub fn env_size(&self) -> u32 {
        self.env_size
    }
}

/// Create a new function with captured environment
#[no_mangle]
pub extern "C" fn clorus_function_new(
    func_ptr: *const u8,
    arity: i32,
    env: *const *mut Value,
    env_size: u32,
) -> *mut Value {
    function_new_with_convention(func_ptr, arity, env, env_size, CALL_CONVENTION_LEGACY)
}

/// Create a compiler-generated function value using the uniform call-frame
/// ABI: `fn(args: *const *mut Value, arg_count: i32, env: *mut i8) -> Value`.
///
/// This is deliberately separate from `clorus_function_new`: embedders can
/// continue to register small, typed native callbacks through the legacy API,
/// while generated language functions are no longer limited by a handwritten
/// set of host signatures.
#[no_mangle]
pub extern "C" fn clorus_function_new_call_frame(
    func_ptr: *const u8,
    arity: i32,
    env: *const *mut Value,
    env_size: u32,
) -> *mut Value {
    function_new_with_convention(func_ptr, arity, env, env_size, CALL_CONVENTION_FRAME)
}

fn function_new_with_convention(
    func_ptr: *const u8,
    arity: i32,
    env: *const *mut Value,
    env_size: u32,
    call_convention: u8,
) -> *mut Value {
    use std::alloc::{alloc, Layout};

    unsafe {
        // Calculate total size: FunctionData + array of env pointers
        let func_data_size = std::mem::size_of::<FunctionData>();
        let env_array_size = (env_size as usize) * std::mem::size_of::<*mut Value>();
        let total_size = func_data_size + env_array_size;

        // Allocate memory for function data + environment array
        let layout = Layout::from_size_align_unchecked(total_size, 8);
        let ptr = alloc(layout) as *mut FunctionData;

        // Initialize function data
        (*ptr).func_ptr = func_ptr;
        (*ptr).arity = arity;
        (*ptr).call_convention = call_convention;
        (*ptr)._padding = [0; 3];
        (*ptr).env_size = env_size;

        // Copy environment pointers (after the FunctionData struct)
        if env_size > 0 {
            let env_dest = ptr.offset(1) as *mut *mut Value;
            std::ptr::copy_nonoverlapping(env, env_dest, env_size as usize);

            // Retain each captured value
            for i in 0..env_size {
                let val = *env_dest.offset(i as isize);
                if !val.is_null() {
                    crate::value::clorus_retain(val);
                }
            }
        }

        // Wrap in Value
        Value::from_function(ptr)
    }
}

type CallFrameFunction = unsafe extern "C" fn(*const *mut Value, i32, *mut i8) -> *mut Value;

unsafe fn call_frame_function(
    func_ptr: *const u8,
    args: *const *mut Value,
    arg_count: i32,
    env_ptr: *mut i8,
) -> *mut Value {
    let function: CallFrameFunction = std::mem::transmute(func_ptr);
    function(args, arg_count, env_ptr)
}

/// Set by `apply` on a call frame's argument count: after the fixed
/// arguments the frame holds the rest seq itself, not yet realized, as
/// Clojure's `RestFn.applyTo` passes it.
const APPLIED_REST: i32 = 1 << 30;

/// Collect the tail of a call frame for a compiler-generated variadic
/// function. Zero trailing arguments use nil, matching direct variadic calls
/// and keeping the representation independent of the caller (JIT or AOT).
/// A frame `apply` made holds the rest seq itself (see `APPLIED_REST`).
#[no_mangle]
pub extern "C" fn clorus_call_frame_rest(
    args: *const *mut Value,
    start: i32,
    arg_count: i32,
) -> *mut Value {
    unsafe {
        if arg_count & APPLIED_REST != 0 {
            return crate::interfaces::retained(*args.offset(start as isize));
        }
        if start < 0 || arg_count < start || (arg_count > 0 && args.is_null()) {
            return Value::nil();
        }
        if start == arg_count {
            return Value::nil();
        }

        let mut rest_vec = crate::vector::clorus_vector_empty();
        for i in start..arg_count {
            let next = crate::vector::clorus_vector_conj(rest_vec, *args.offset(i as isize));
            crate::value::clorus_release(rest_vec);
            rest_vec = next;
        }
        // As Clojure, a rest parameter is a seq (nil handled above).
        crate::vector_seq::clorus_rest_seq(rest_vec)
    }
}

unsafe fn call_non_variadic_function(
    func_ptr: *const u8,
    args: *const *mut Value,
    arg_count: i32,
    env_ptr: *mut i8,
) -> *mut Value {
    match arg_count {
        0 => {
            let f: extern "C" fn(*mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(env_ptr)
        }
        1 => {
            let f: extern "C" fn(*mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), env_ptr)
        }
        2 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), env_ptr)
        }
        3 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), env_ptr)
        }
        4 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), *args.offset(3), env_ptr)
        }
        5 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), *args.offset(3), *args.offset(4), env_ptr)
        }
        6 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), *args.offset(3), *args.offset(4), *args.offset(5), env_ptr)
        }
        _ => {
            call_error(crate::error::Kind::IllegalState, format!("internal error: no direct-call adapter for {arg_count} arguments; compiled functions are called through call frames"))
        }
    }
}

unsafe fn call_variadic_function(
    func_ptr: *const u8,
    args: *const *mut Value,
    arg_count: i32,
    fixed_count: i32,
    env_ptr: *mut i8,
) -> *mut Value {
    if arg_count < fixed_count {
        return wrong_arg_count(arg_count);
    }

    // The callee borrows its parameters, the rest seq among them.
    let rest_vec = clorus_call_frame_rest(args, fixed_count, arg_count);
    let result = call_variadic_with_rest(func_ptr, args, fixed_count, rest_vec, env_ptr);
    crate::value::clorus_release(rest_vec);
    result
}

/// Call a direct-convention variadic function with its `fixed_count`
/// arguments from `args` and the rest seq `rest_vec`, all borrowed.
unsafe fn call_variadic_with_rest(
    func_ptr: *const u8,
    args: *const *mut Value,
    fixed_count: i32,
    rest_vec: *mut Value,
    env_ptr: *mut i8,
) -> *mut Value {
    match fixed_count {
        0 => {
            let f: extern "C" fn(*mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(rest_vec, env_ptr)
        }
        1 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), rest_vec, env_ptr)
        }
        2 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), rest_vec, env_ptr)
        }
        3 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), rest_vec, env_ptr)
        }
        4 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), *args.offset(3), rest_vec, env_ptr)
        }
        5 => {
            let f: extern "C" fn(*mut Value, *mut Value, *mut Value, *mut Value, *mut Value, *mut Value, *mut i8) -> *mut Value = std::mem::transmute(func_ptr);
            f(*args.offset(0), *args.offset(1), *args.offset(2), *args.offset(3), *args.offset(4), rest_vec, env_ptr)
        }
        _ => {
            call_error(crate::error::Kind::IllegalState, format!("internal error: no direct-call adapter for {fixed_count} fixed arguments; compiled functions are called through call frames"))
        }
    }
}

/// What `apply` needs to know of a compiled function: its largest fixed
/// arity, and its variadic arity, if it has one.
struct Arities {
    largest_fixed: Option<i32>,
    variadic: Option<Variadic>,
}

/// A variadic arity: its fixed parameter count and how to call it.
struct Variadic {
    fixed: i32,
    func_ptr: *const u8,
    call_convention: u8,
    env_ptr: *mut i8,
}

/// The arities of the function value `f`, or None for a value that is
/// not a compiled function (a map, a keyword, a var).
unsafe fn arities(f: *mut Value) -> Option<Arities> {
    use crate::value::ValueTag;
    let variadic = |encoded: i32, func_ptr, call_convention, env_ptr| {
        (encoded < 0).then(|| Variadic { fixed: -encoded - 1, func_ptr, call_convention, env_ptr })
    };
    match crate::value::tag_of(f) {
        ValueTag::Function => {
            let data = (*f).as_function();
            let env_ptr = if (*data).env_size > 0 { data.offset(1) as *mut i8 } else { std::ptr::null_mut() };
            let arity = (*data).arity;
            Some(Arities {
                largest_fixed: (arity >= 0).then_some(arity),
                variadic: variadic(arity, (*data).func_ptr, (*data).call_convention, env_ptr),
            })
        }
        ValueTag::MultiArityFunction => {
            let data = (*f).as_multi_arity_function();
            let variants = std::slice::from_raw_parts(data.offset(1) as *const ArityVariant, (*data).arity_count as usize);
            let env_ptr = if (*data).env_size > 0 {
                (data.offset(1) as *const ArityVariant).offset((*data).arity_count as isize) as *mut i8
            } else {
                std::ptr::null_mut()
            };
            Some(Arities {
                largest_fixed: variants.iter().map(|v| v.arity).filter(|a| *a >= 0).max(),
                variadic: variants
                    .iter()
                    .find_map(|v| variadic(v.arity, v.func_ptr, (*data).call_convention, env_ptr)),
            })
        }
        _ => None,
    }
}

/// `(apply f args)` of a compiled function, as Clojure's `applyTo`: the
/// arguments are realized only as far as choosing the arity needs. Past a
/// variadic arity's fixed parameters, the rest of `args` is its rest seq,
/// unrealized, so `(apply concat (map f (range)))` works on an infinite
/// seq. Borrows both.
unsafe fn apply_compiled(f: *mut Value, args: *mut Value, arities: Arities) -> *mut Value {
    let limit = match (&arities.variadic, arities.largest_fixed) {
        (Some(v), _) => v.fixed as usize,
        (None, Some(n)) => n as usize + 1,
        (None, None) => 0,
    };
    let (mut items, rest) = match crate::interfaces::items_up_to(args, limit) {
        Ok(found) => found,
        Err(e) => return e,
    };
    let result = if crate::interfaces::is_nil(rest) {
        clorus_function_call(f, items.as_ptr(), items.len() as i32)
    } else if let Some(v) = arities.variadic {
        items.push(crate::interfaces::retained(rest));
        if v.call_convention == CALL_CONVENTION_FRAME {
            call_frame_function(v.func_ptr, items.as_ptr(), (v.fixed + 1) | APPLIED_REST, v.env_ptr)
        } else {
            call_variadic_with_rest(v.func_ptr, items.as_ptr(), v.fixed, rest, v.env_ptr)
        }
    } else {
        // More arguments than any arity takes.
        wrong_arg_count(limit as i32 + 1)
    };
    crate::value::clorus_release(rest);
    items.into_iter().for_each(|item| crate::value::clorus_release(item));
    result
}

/// The items of the seqable `args`, each realized once, in order, owned;
/// or the exception realizing them raised. Borrows `args`.
pub(crate) fn realize_items(args: *mut Value) -> Result<Vec<*mut Value>, *mut Value> {
    unsafe { crate::interfaces::items(args) }
}

/// `(apply f args)`, as Clojure's `applyTo`: call `f` with the items of
/// the seqable `args`, each realized once, in order. Borrows both. An
/// exception realizing `args` is the result, and `f` is not called.
/// Call the function value `f` with `args` (borrowed): its result, or the
/// exception it raised.
pub(crate) unsafe fn call(f: *mut Value, args: &[*mut Value]) -> crate::interfaces::Raises<*mut Value> {
    let result = clorus_function_call(f, args.as_ptr(), args.len() as i32);
    if !result.is_null() && crate::value::tag_of(result) == crate::value::ValueTag::Exception {
        Err(result)
    } else {
        Ok(result)
    }
}

#[no_mangle]
pub extern "C" fn clorus_apply(f: *mut Value, args: *mut Value) -> *mut Value {
    // A type implementing IFn's applyTo takes the arguments as one seq.
    if let Some(apply_to) = unsafe { crate::protocols::own_implementation(f, "clojure.lang.IFn/applyTo") } {
        return unsafe {
            match crate::interfaces::seq(args) {
                Ok(seq) => {
                    let result = clorus_function_call(apply_to, [f, seq].as_ptr(), 2);
                    crate::value::clorus_release(seq);
                    result
                }
                Err(exception) => exception,
            }
        };
    }
    if let Some(arities) = unsafe { arities(f) } {
        return unsafe { apply_compiled(f, args, arities) };
    }
    match realize_items(args) {
        Ok(items) => {
            let result = clorus_function_call(f, items.as_ptr(), items.len() as i32);
            items.into_iter().for_each(|item| crate::value::clorus_release(item));
            result
        }
        Err(e) => e,
    }
}

#[no_mangle]
pub extern "C" fn clorus_function_call(
    func_val: *mut Value,
    args: *const *mut Value,
    arg_count: i32,
) -> *mut Value {
    unsafe {
        if arg_count < 0 {
            return call_error(crate::error::Kind::IllegalState, format!("internal error: negative argument count {arg_count}"));
        }
        if func_val.is_null() {
            return call_error(crate::error::Kind::Nil, "Cannot call nil as a function".to_string());
        }

        // Be defensive at the runtime boundary: call sites should pass function values.
        // If a Var is passed, auto-deref it here to avoid UB in mixed call paths.
        if crate::value::tag_of(func_val) == crate::value::ValueTag::Var {
            let value = crate::var::clorus_var_get((*func_val).as_var());
            if value.is_null() {
                let name = &(*(*func_val).as_var()).name;
                return call_error(crate::error::Kind::IllegalState, format!("Attempting to call unbound fn: #'{name}"));
            }
            // Called through its var, a function is named in the error, as
            // Clojure names it.
            if !takes(value, arg_count) {
                crate::value::clorus_release(value);
                return clorus_arity_error(func_val, std::ptr::null(), arg_count);
            }
            let result = clorus_function_call(value, args, arg_count);
            crate::value::clorus_release(value);
            return result;
        }
        let target = func_val;

        let target_tag = crate::value::tag_of(target);
        if target_tag != crate::value::ValueTag::Function
            && target_tag != crate::value::ValueTag::MultiArityFunction
        {
            if let Some(result) = invoke_value(target, target_tag, args, arg_count) {
                return result;
            }
            return if target_tag == crate::value::ValueTag::Nil {
                call_error(crate::error::Kind::Nil, "Cannot call nil as a function".to_string())
            } else {
                // Clojure's error: the value is not an IFn.
                crate::protocols::cast_error(target, "clojure.lang.IFn")
            };
        }

        // Check if this is a multi-arity function
        if target_tag == crate::value::ValueTag::MultiArityFunction {
            // Dispatch to multi-arity function handler
            return clorus_multi_arity_function_call(target, args, arg_count);
        }

        // Extract function data (regular single-arity function)
        let func_data = (*target).as_function();

        // Check arity
        // Non-variadic: arity >= 0 and exact match required.
        // Variadic: arity < 0 encodes fixed prefix as (-arity - 1).
        let encoded_arity = (*func_data).arity;
        if !arity_takes(encoded_arity, arg_count) {
            return wrong_arg_count(arg_count);
        }

        // Get function pointer
        let func_ptr = (*func_data).func_ptr;

        // Get environment pointer (stored after FunctionData struct)
        // Cast to *mut i8 (same as value_ptr_type in codegen)
        let env_ptr = if (*func_data).env_size > 0 {
            func_data.offset(1) as *mut i8
        } else {
            std::ptr::null_mut()
        };

        if (*func_data).call_convention == CALL_CONVENTION_FRAME {
            return call_frame_function(func_ptr, args, arg_count, env_ptr);
        }

        if encoded_arity >= 0 {
            call_non_variadic_function(func_ptr, args, arg_count, env_ptr)
        } else {
            let fixed_count = -encoded_arity - 1;
            call_variadic_function(func_ptr, args, arg_count, fixed_count, env_ptr)
        }
    }
}

/// Call a function with a vector of arguments (convenience for apply)
#[no_mangle]
pub extern "C" fn clorus_call_with_vector(
    func_val: *mut Value,
    args_vector: *mut Value,
) -> *mut Value {
    // Nil-safe: real Clojure's `(apply f nil)` calls f with no args, and
    // the raw clorus_vector_count/clorus_vector_nth assume their input
    // is always an actual PersistentVector, crashing on nil (see
    // clorus_vector_rest's doc comment for why nil -- not an empty
    // vector -- is now a normal, common "no args" representation).
    let count = crate::collections::clorus_count(args_vector) as u64;

    // Extract arguments from vector into array
    let mut args_array: Vec<*mut Value> = Vec::with_capacity(count as usize);
    for i in 0..count {
        let arg = crate::collections::clorus_nth(args_vector, i as i64);
        args_array.push(arg);
    }

    // The arguments were borrowed by the call; release ours after it.
    let result = clorus_function_call(func_val, args_array.as_ptr(), count as i32);
    for arg in args_array {
        crate::value::clorus_release(arg);
    }
    result
}

/// Allocate environment array for closures
/// Returns a pointer to an array of `size` Value pointers
#[no_mangle]
pub extern "C" fn clorus_alloc_env(size: u32) -> *mut *mut Value {
    use std::alloc::{alloc, Layout};

    unsafe {
        if size == 0 {
            return std::ptr::null_mut();
        }

        // Allocate array of Value pointers
        let array_size = (size as usize) * std::mem::size_of::<*mut Value>();
        let layout = Layout::from_size_align_unchecked(array_size, 8);
        let ptr = alloc(layout) as *mut *mut Value;

        // Initialize to null
        for i in 0..size {
            *ptr.offset(i as isize) = std::ptr::null_mut();
        }

        ptr
    }
}

/// Create a new multi-arity function
/// arities: array of (arity, func_ptr) pairs
/// arity_count: number of arity variants
/// env: captured environment (shared across all arities)
/// env_size: number of captured values
#[no_mangle]
pub extern "C" fn clorus_multi_arity_function_new(
    arities: *const ArityVariant,
    arity_count: u32,
    env: *const *mut Value,
    env_size: u32,
) -> *mut Value {
    multi_arity_function_new_with_convention(
        arities,
        arity_count,
        env,
        env_size,
        CALL_CONVENTION_LEGACY,
    )
}

/// Create a multi-arity compiler-generated closure whose variants all use the
/// uniform call-frame ABI documented by `clorus_function_new_call_frame`.
#[no_mangle]
pub extern "C" fn clorus_multi_arity_function_new_call_frame(
    arities: *const ArityVariant,
    arity_count: u32,
    env: *const *mut Value,
    env_size: u32,
) -> *mut Value {
    multi_arity_function_new_with_convention(
        arities,
        arity_count,
        env,
        env_size,
        CALL_CONVENTION_FRAME,
    )
}

/// A function: it takes metadata, and is called through `invoke`.
pub(crate) struct FunctionType;
pub(crate) static FUNCTION: FunctionType = FunctionType;

impl crate::interfaces::ValueType for FunctionType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
}

/// A function with metadata is a new function value running the same code
/// over the same captured values.
impl crate::interfaces::IObj for FunctionType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        if crate::value::tag_of(this) == crate::value::ValueTag::Function {
            let data = &*(*this).as_function();
            let env = (data as *const FunctionData).offset(1) as *const *mut Value;
            Ok(function_new_with_convention(data.func_ptr, data.arity, env, data.env_size, data.call_convention))
        } else {
            let data = &*(*this).as_multi_arity_function();
            let variants = (data as *const MultiArityFunctionData).offset(1) as *const ArityVariant;
            let env = variants.offset(data.arity_count as isize) as *const *mut Value;
            Ok(multi_arity_function_new_with_convention(variants, data.arity_count, env, data.env_size, data.call_convention))
        }
    }
}

fn multi_arity_function_new_with_convention(
    arities: *const ArityVariant,
    arity_count: u32,
    env: *const *mut Value,
    env_size: u32,
    call_convention: u8,
) -> *mut Value {
    use std::alloc::{alloc, Layout};

    unsafe {
        // Calculate total size
        let header_size = std::mem::size_of::<MultiArityFunctionData>();
        let variants_size = (arity_count as usize) * std::mem::size_of::<ArityVariant>();
        let env_array_size = (env_size as usize) * std::mem::size_of::<*mut Value>();
        let total_size = header_size + variants_size + env_array_size;

        // Allocate memory
        let layout = Layout::from_size_align_unchecked(total_size, 8);
        let ptr = alloc(layout) as *mut MultiArityFunctionData;

        // Initialize header
        (*ptr).arity_count = arity_count;
        (*ptr).env_size = env_size;
        (*ptr).call_convention = call_convention;
        (*ptr)._padding = [0; 7];

        // Copy arity variants (after header)
        let variants_dest = ptr.offset(1) as *mut ArityVariant;
        std::ptr::copy_nonoverlapping(arities, variants_dest, arity_count as usize);

        // Copy environment (after variants)
        if env_size > 0 {
            let env_dest = variants_dest.offset(arity_count as isize) as *mut *mut Value;
            std::ptr::copy_nonoverlapping(env, env_dest, env_size as usize);

            // Retain each captured value
            for i in 0..env_size {
                let val = *env_dest.offset(i as isize);
                if !val.is_null() {
                    crate::value::clorus_retain(val);
                }
            }
        }

        // Wrap in Value as multi-arity function
        Value::from_multi_arity_function(ptr)
    }
}

/// Call a multi-arity function with runtime dispatch
#[no_mangle]
pub extern "C" fn clorus_multi_arity_function_call(
    func_val: *mut Value,
    args: *const *mut Value,
    arg_count: i32,
) -> *mut Value {
    unsafe {
        if arg_count < 0 {
            return call_error(crate::error::Kind::IllegalState, format!("internal error: negative argument count {arg_count}"));
        }
        // Extract multi-arity function data
        let multi_func_data = (*func_val).as_multi_arity_function();

        // Get arity variants array
        let variants = multi_func_data.offset(1) as *const ArityVariant;

        // Find matching arity variant (prefer exact arity over variadic)
        let mut matched_variant: *const ArityVariant = std::ptr::null();
        for i in 0..(*multi_func_data).arity_count {
            let variant = variants.offset(i as isize);
            if (*variant).arity >= 0 && (*variant).arity == arg_count {
                matched_variant = variant;
                break;
            }
        }
        if matched_variant.is_null() {
            for i in 0..(*multi_func_data).arity_count {
                let variant = variants.offset(i as isize);
                if (*variant).arity < 0 {
                    let fixed_count = -(*variant).arity - 1;
                    if arg_count >= fixed_count {
                        matched_variant = variant;
                        break;
                    }
                }
            }
        }

        if matched_variant.is_null() {
            return wrong_arg_count(arg_count);
        }

        // Get environment pointer (after variants array)
        let env_ptr = if (*multi_func_data).env_size > 0 {
            variants.offset((*multi_func_data).arity_count as isize) as *mut i8
        } else {
            std::ptr::null_mut()
        };

        let func_ptr = (*matched_variant).func_ptr;
        let encoded_arity = (*matched_variant).arity;
        if (*multi_func_data).call_convention == CALL_CONVENTION_FRAME {
            call_frame_function(func_ptr, args, arg_count, env_ptr)
        } else if encoded_arity >= 0 {
            call_non_variadic_function(func_ptr, args, arg_count, env_ptr)
        } else {
            let fixed_count = -encoded_arity - 1;
            call_variadic_function(func_ptr, args, arg_count, fixed_count, env_ptr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn count_call_frame(
        _args: *const *mut Value,
        arg_count: i32,
        _env: *mut i8,
    ) -> *mut Value {
        Value::long(arg_count as i64)
    }

    #[test]
    fn call_frame_accepts_arbitrary_fixed_arity() {
        unsafe {
            let function = clorus_function_new_call_frame(
                count_call_frame as *const u8,
                7,
                std::ptr::null(),
                0,
            );
            let args = (0..7).map(Value::long).collect::<Vec<_>>();
            let result = clorus_function_call(function, args.as_ptr(), args.len() as i32);

            assert_eq!(crate::value::long_of(result), 7);

            crate::value::clorus_release(result);
            crate::value::clorus_release(function);
            for arg in args {
                crate::value::clorus_release(arg);
            }
        }
    }
}

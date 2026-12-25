//! Compiled forms run through the JIT the way `clorus run` loads them:
//! `Loader` resolves every runtime function from this process and refuses a
//! module that calls one it cannot find, so no test keeps its own list.
use clorus::load::{printed, Loader};
use clorus::{parse, CodeGen};
use inkwell::context::Context;

/// `source`'s single form, compiled and run; its value as `pr-str` prints
/// it, or the error of an exception nothing caught.
fn eval(source: &str) -> Result<String, String> {
    // As `clorus run`: keep every runtime function in this binary, where
    // the JIT finds it.
    clorus_runtime::keep_alive::retain_all_runtime_symbols();
    let context = Context::create();
    let mut codegen = CodeGen::new(&context, "test");
    let mut loader = Loader::new(&mut codegen)?;
    let exprs = parse(source).map_err(|e| e.to_string())?;
    for expr in &exprs {
        loader.load(&mut codegen, expr)?;
    }
    let value = loader.flush(&mut codegen)?;
    Ok(printed(value.as_ptr()))
}

#[test]
fn arithmetic() {
    assert_eq!(eval("(+ 1 2)").unwrap(), "3");
    assert_eq!(eval("(* 1.5 2)").unwrap(), "3.0");
}

#[test]
fn string_literal() {
    assert_eq!(eval(r#""Hello Clorus""#).unwrap(), r#""Hello Clorus""#);
}

#[test]
fn let_binding() {
    assert_eq!(eval("(let [x 10] x)").unwrap(), "10");
    assert_eq!(eval("(let [x 10 y (inc x)] (* x y))").unwrap(), "110");
}

#[test]
fn if_expression() {
    assert_eq!(eval("(if (< 5 10) 100 200)").unwrap(), "100");
}

#[test]
fn primitive_loop_and_overflow() {
    assert_eq!(eval("(loop [i 0 acc 0] (if (< i 100) (recur (inc i) (+ acc i)) acc))").unwrap(), "4950");
    let overflow = eval("(+ 9223372036854775807 1)").unwrap_err();
    assert!(overflow.contains("long overflow"), "{overflow}");
}

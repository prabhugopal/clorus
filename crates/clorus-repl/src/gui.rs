//! `clorus repl --gui`: the REPL for code that opens windows.
//!
//! A GUI toolkit's event loop runs on the main thread (macOS requires it)
//! and takes it over until the app quits. So here the main thread runs the
//! platform's event loop, and evaluates each input there, as a compiled
//! program would run the same code; only reading the terminal moves to
//! another thread, which sends the main thread source text, nothing else.
//!
//! An input is evaluated when it arrives, from the event loop, even from
//! one a toolkit runs inside an evaluation (`(run app ...)` returns only
//! when the app quits): the prompt comes back whenever the main thread is
//! about to wait for events, so after an input that opens a window it comes
//! back with the window open, and later inputs can change it. An input's
//! result is printed when its evaluation returns.
//!
//! While an evaluation runs, its windows are not redrawn, as in any GUI
//! program's main thread: long work belongs in a `future`. The exception
//! is the slow part of compiling one, building the Rust bridge: Cargo runs
//! while the event loop goes on, windows being drawn and answering, and
//! the inputs typed meanwhile wait until the build is done.

#[cfg(target_os = "macos")]
use std::sync::mpsc::{self, Receiver, Sender};

use clorus::program::Program;

use crate::Reader;

/// What the reading thread sends the main thread.
#[cfg(target_os = "macos")]
pub(crate) enum Message {
    /// A complete input, to evaluate.
    Input(String),
    /// `:quit`, or the end of input.
    Quit,
}

/// What the main thread sends back when it is ready for the next input.
#[cfg(target_os = "macos")]
pub(crate) struct Prompt {
    /// The namespace the next input is read in.
    pub namespace: String,
    /// The names to complete.
    pub names: Vec<String>,
}

#[cfg(target_os = "macos")]
pub(crate) fn run(program: &Program, reader: Reader, first_input: Option<String>) -> Result<(), String> {
    let event_loop = platform::EventLoop::new()?;
    let waker = event_loop.waker();
    let (to_main, inputs) = mpsc::channel();
    if let Some(first) = first_input {
        let _ = to_main.send(Message::Input(first));
    }
    let (prompts, from_main) = mpsc::channel();
    let reading = std::thread::Builder::new()
        .name("clorus-repl-input".to_string())
        .spawn(move || read_inputs(reader, &from_main, &to_main, &waker))
        .map_err(|e| format!("cannot start the REPL's input thread: {e}"))?;
    // A Rust bridge an input needs is built while the event loop runs on.
    clorus_bridge::while_waiting_for_cargo(Some(platform::keep_drawing));
    event_loop.serve(
        inputs,
        &|source| crate::eval(program, source),
        &|| Prompt { namespace: program.repl_namespace(), names: program.var_names() },
        prompts,
    );
    clorus_bridge::while_waiting_for_cargo(None);
    reading.join().unwrap_or_else(|_| Err("the REPL's input thread panicked".to_string()))
}

/// The platforms the GUI REPL does not support yet: it says so before
/// reading anything.
#[cfg(not(target_os = "macos"))]
pub(crate) fn run(_: &Program, _: Reader, _: Option<String>) -> Result<(), String> {
    Err("the GUI event loop (`clorus repl --gui`, `clorus run --repl`) runs on macOS so far; on this platform use `clorus repl` or `clorus run`".to_string())
}

/// Read an input each time the main thread asks for one, until `:quit` or
/// the end of input.
#[cfg(target_os = "macos")]
fn read_inputs(mut reader: Reader, prompts: &Receiver<Prompt>, inputs: &Sender<Message>, waker: &platform::Waker) -> Result<(), String> {
    let outcome = loop {
        let Ok(prompt) = prompts.recv() else { break Ok(()) };
        match reader.next(&prompt.namespace, prompt.names) {
            Ok(Some(source)) => {
                if inputs.send(Message::Input(source)).is_err() {
                    break Ok(());
                }
                waker.wake();
            }
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    // The history is saved before the main thread may end the process.
    drop(reader);
    let _ = inputs.send(Message::Quit);
    waker.wake();
    outcome
}

#[cfg(target_os = "macos")]
mod platform {
    //! The current thread's CoreFoundation run loop, which every macOS
    //! toolkit's event loop runs (AppKit's, so gpui's and winit's): a source
    //! on it in the common modes is served by any of them, while a window
    //! is resized or a menu is open too.

    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::mpsc::{Receiver, Sender, TryRecvError};

    use super::{Message, Prompt};

    type RunLoop = *mut c_void;
    type Source = *mut c_void;
    type Observer = *mut c_void;
    type Mode = *const c_void;

    /// `CFRunLoopSourceContext`, version 0.
    #[repr(C)]
    struct SourceContext {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
        equal: *const c_void,
        hash: *const c_void,
        schedule: *const c_void,
        cancel: *const c_void,
        perform: unsafe extern "C" fn(*const c_void),
    }

    /// `CFRunLoopObserverContext`.
    #[repr(C)]
    struct ObserverContext {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
    }

    /// `kCFRunLoopBeforeWaiting`.
    const BEFORE_WAITING: usize = 1 << 5;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: Mode;
        static kCFRunLoopDefaultMode: Mode;
        fn CFRunLoopGetCurrent() -> RunLoop;
        fn CFRunLoopRun();
        fn CFRunLoopRunInMode(mode: Mode, seconds: f64, return_after_source_handled: u8) -> i32;
        fn CFRunLoopStop(run_loop: RunLoop);
        fn CFRunLoopWakeUp(run_loop: RunLoop);
        fn CFRunLoopSourceCreate(allocator: *const c_void, order: isize, context: *mut SourceContext) -> Source;
        fn CFRunLoopAddSource(run_loop: RunLoop, source: Source, mode: Mode);
        fn CFRunLoopSourceSignal(source: Source);
        fn CFRunLoopSourceInvalidate(source: Source);
        fn CFRunLoopObserverCreate(
            allocator: *const c_void,
            activities: usize,
            repeats: u8,
            order: isize,
            callout: unsafe extern "C" fn(Observer, usize, *mut c_void),
            context: *mut ObserverContext,
        ) -> Observer;
        fn CFRunLoopAddObserver(run_loop: RunLoop, observer: Observer, mode: Mode);
        fn CFRunLoopObserverInvalidate(observer: Observer);
        fn CFRetain(object: *const c_void) -> *const c_void;
        fn CFRelease(object: *const c_void);
    }

    thread_local! {
        /// The input source of the `serve` running on this thread; null
        /// when none is.
        static SERVED: Cell<Source> = const { Cell::new(ptr::null_mut()) };
        /// Whether this thread waits for a build (`keep_drawing`): inputs
        /// and the prompt wait until it is done.
        static BUILDING: Cell<bool> = const { Cell::new(false) };
        /// Whether an input arrived while it did.
        static HELD: Cell<bool> = const { Cell::new(false) };
    }

    /// What a thread waiting for Cargo does meanwhile. The thread serving
    /// runs its event loop a short while, so its windows go on being drawn
    /// and answering, but evaluates nothing: an input arriving meanwhile is
    /// looked for again after. Any other thread sleeps as long.
    pub(crate) fn keep_drawing() {
        let source = SERVED.with(Cell::get);
        if source.is_null() || BUILDING.with(Cell::get) {
            std::thread::sleep(std::time::Duration::from_millis(10));
            return;
        }
        BUILDING.with(|building| building.set(true));
        // SAFETY: this thread's run loop, in the mode toolkits draw in.
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, 0) };
        BUILDING.with(|building| building.set(false));
        if HELD.with(|held| held.replace(false)) {
            // SAFETY: the source of the `serve` running, live while it runs.
            unsafe { CFRunLoopSourceSignal(source) };
        }
    }

    /// The current thread's run loop, with a source for the REPL's inputs.
    pub(crate) struct EventLoop {
        run_loop: RunLoop,
        source: Source,
        /// What the source's callback serves: the `State` of the `serve`
        /// running, null when none is. Boxed: the source keeps its address.
        serving: Box<Cell<*const c_void>>,
    }

    /// Wakes the event loop to look for an input: sent to the reading
    /// thread. CoreFoundation's signal and wake-up are safe from any thread.
    pub(crate) struct Waker {
        run_loop: RunLoop,
        source: Source,
    }

    // SAFETY: the waker only signals the source and wakes the run loop,
    // which CoreFoundation allows from any thread, and holds a reference to
    // each, so both outlive it.
    unsafe impl Send for Waker {}

    impl Waker {
        pub(crate) fn wake(&self) {
            // SAFETY: both are retained by this waker.
            unsafe {
                CFRunLoopSourceSignal(self.source);
                CFRunLoopWakeUp(self.run_loop);
            }
        }
    }

    impl Drop for Waker {
        fn drop(&mut self) {
            // SAFETY: retained when this waker was made.
            unsafe {
                CFRelease(self.source);
                CFRelease(self.run_loop);
            }
        }
    }

    /// What one `serve` works with; its callbacks find it through their
    /// `info` pointer.
    struct State<'a> {
        inputs: Receiver<Message>,
        eval: &'a dyn Fn(&str),
        prompt: &'a dyn Fn() -> Prompt,
        prompts: Sender<Prompt>,
        /// Whether the reading thread waits for a prompt.
        prompt_owed: Cell<bool>,
        /// How many evaluations are running, nested in event loops.
        evaluating: Cell<usize>,
        run_loop: RunLoop,
        source: Source,
    }

    impl EventLoop {
        pub(crate) fn new() -> Result<Self, String> {
            let serving: Box<Cell<*const c_void>> = Box::new(Cell::new(ptr::null()));
            let mut context = SourceContext {
                version: 0,
                info: &*serving as *const Cell<*const c_void> as *mut c_void,
                retain: ptr::null(),
                release: ptr::null(),
                copy_description: ptr::null(),
                equal: ptr::null(),
                hash: ptr::null(),
                schedule: ptr::null(),
                cancel: ptr::null(),
                perform: input_arrived,
            };
            // SAFETY: the context is copied; its info, `serving`, is kept
            // with the source and outlives it (the source is invalidated
            // when this is dropped).
            unsafe {
                let run_loop = CFRunLoopGetCurrent();
                let source = CFRunLoopSourceCreate(ptr::null(), 0, &mut context);
                if source.is_null() {
                    return Err("cannot attach the REPL to the event loop".to_string());
                }
                CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
                CFRetain(run_loop);
                Ok(EventLoop { run_loop, source, serving })
            }
        }

        pub(crate) fn waker(&self) -> Waker {
            // SAFETY: live objects; the waker releases what it retains.
            unsafe {
                CFRetain(self.source);
                CFRetain(self.run_loop);
            }
            Waker { run_loop: self.run_loop, source: self.source }
        }

        /// Run this thread's event loop until a `Message::Quit` arrives,
        /// evaluating each input that arrives with `eval`, and sending a
        /// `prompt()` to `prompts` when the loop is about to wait after one
        /// (first, when it first waits).
        ///
        /// `Message::Quit` while an evaluation runs, in an event loop it
        /// runs, ends the process, as leaving Clojure's REPL does: that loop
        /// cannot be returned from.
        pub(crate) fn serve(&self, inputs: Receiver<Message>, eval: &dyn Fn(&str), prompt: &dyn Fn() -> Prompt, prompts: Sender<Prompt>) {
            let state = State {
                inputs,
                eval,
                prompt,
                prompts,
                prompt_owed: Cell::new(true),
                evaluating: Cell::new(0),
                run_loop: self.run_loop,
                source: self.source,
            };
            let info = &state as *const State as *mut c_void;
            let mut context = ObserverContext {
                version: 0,
                info,
                retain: ptr::null(),
                release: ptr::null(),
                copy_description: ptr::null(),
            };
            self.serving.set(info);
            SERVED.with(|served| served.set(self.source));
            // SAFETY: `state` outlives the observer, invalidated below, and
            // the source's use of it, which `serving` ends below.
            unsafe {
                let observer = CFRunLoopObserverCreate(ptr::null(), BEFORE_WAITING, 1, 0, about_to_wait, &mut context);
                CFRunLoopAddObserver(self.run_loop, observer, kCFRunLoopCommonModes);
                // An input sent before the loop ran is looked for too.
                CFRunLoopSourceSignal(self.source);
                CFRunLoopRun();
                CFRunLoopObserverInvalidate(observer);
                CFRelease(observer);
            }
            SERVED.with(|served| served.set(ptr::null_mut()));
            self.serving.set(ptr::null());
        }
    }

    impl Drop for EventLoop {
        fn drop(&mut self) {
            // SAFETY: made in `new`; invalidating removes it from the loop,
            // so its callback, which reads `serving`, no longer runs.
            unsafe {
                CFRunLoopSourceInvalidate(self.source);
                CFRelease(self.source);
                CFRelease(self.run_loop);
            }
        }
    }

    /// The source's callback: an input may have arrived.
    unsafe extern "C" fn input_arrived(info: *const c_void) {
        // SAFETY: `info` is the event loop's `serving`, which holds a live
        // `State` while one serves, else null.
        let Some(state) = (unsafe { (*info.cast::<Cell<*const c_void>>()).get().cast::<State>().as_ref() }) else {
            return;
        };
        if BUILDING.with(Cell::get) {
            HELD.with(|held| held.set(true));
            return;
        }
        match state.inputs.try_recv() {
            Ok(Message::Input(source)) => {
                state.prompt_owed.set(true);
                state.evaluating.set(state.evaluating.get() + 1);
                (state.eval)(&source);
                state.evaluating.set(state.evaluating.get() - 1);
                // Any other input waiting is evaluated next time round.
                // SAFETY: the source is live while it serves.
                unsafe { CFRunLoopSourceSignal(state.source) };
            }
            Ok(Message::Quit) | Err(TryRecvError::Disconnected) => {
                if state.evaluating.get() == 0 {
                    // SAFETY: the loop `serve` runs.
                    unsafe { CFRunLoopStop(state.run_loop) };
                } else {
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    std::process::exit(0);
                }
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// The observer's callback: the loop is about to wait for events.
    unsafe extern "C" fn about_to_wait(_: Observer, _: usize, info: *mut c_void) {
        // SAFETY: `info` is the `State` of the `serve` that made the
        // observer, which outlives it.
        let state = unsafe { &*info.cast::<State>() };
        if !BUILDING.with(Cell::get) && state.prompt_owed.replace(false) {
            let _ = state.prompts.send((state.prompt)());
        }
    }

    #[cfg(test)]
    mod tests {
        use std::cell::{Cell, RefCell};
        use std::sync::mpsc;

        use super::super::{Message, Prompt};
        use super::*;

        /// Inputs are evaluated in an event loop an evaluation runs, the
        /// prompt coming back while it runs; its own result comes when it
        /// returns.
        #[test]
        fn inputs_are_evaluated_inside_an_event_loop_an_input_runs() {
            let event_loop = EventLoop::new().unwrap();
            let waker = event_loop.waker();
            let (to_main, inputs) = mpsc::channel();
            let (prompts, from_main) = mpsc::channel::<Prompt>();
            let (nest_returned, nest_done) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                for input in ["nest", "inside", "stop"] {
                    from_main.recv().unwrap();
                    to_main.send(Message::Input(input.to_string())).unwrap();
                    waker.wake();
                }
                // Quit once `nest` has returned: quitting inside it would
                // end the process.
                nest_done.recv().unwrap();
                to_main.send(Message::Quit).unwrap();
                waker.wake();
            });
            let log = RefCell::new(Vec::new());
            let stopped = Cell::new(false);
            let eval = |input: &str| {
                log.borrow_mut().push(format!("start {input}"));
                match input {
                    // As a toolkit's `run`: an event loop of its own, until
                    // something running in it says stop.
                    "nest" => {
                        while !stopped.get() {
                            // SAFETY: this thread's run loop, in its default mode.
                            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, 0) };
                        }
                    }
                    "stop" => stopped.set(true),
                    _ => {}
                }
                log.borrow_mut().push(format!("end {input}"));
                if input == "nest" {
                    nest_returned.send(()).unwrap();
                }
            };
            let prompt = || Prompt { namespace: "user".to_string(), names: Vec::new() };
            event_loop.serve(inputs, &eval, &prompt, prompts);
            reader.join().unwrap();
            assert_eq!(
                log.into_inner(),
                ["start nest", "start inside", "end inside", "start stop", "end stop", "end nest"]
            );
        }

        /// While an input waits for a build, the event loop goes on (a
        /// window's source keeps firing), and an input arriving meanwhile
        /// is evaluated after it, not inside it.
        #[test]
        fn the_event_loop_runs_on_while_an_input_waits_for_a_build() {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static DRAWN: AtomicUsize = AtomicUsize::new(0);
            unsafe extern "C" fn draw(_: *const c_void) {
                DRAWN.fetch_add(1, Ordering::SeqCst);
            }
            // A window being redrawn: a source of its own, signaled from
            // another thread as a display link would.
            let mut context = SourceContext {
                version: 0,
                info: ptr::null_mut(),
                retain: ptr::null(),
                release: ptr::null(),
                copy_description: ptr::null(),
                equal: ptr::null(),
                hash: ptr::null(),
                schedule: ptr::null(),
                cancel: ptr::null(),
                perform: draw,
            };
            // SAFETY: this thread's run loop; the source is invalidated below.
            let (run_loop, window) = unsafe {
                let run_loop = CFRunLoopGetCurrent();
                let window = CFRunLoopSourceCreate(ptr::null(), 0, &mut context);
                CFRunLoopAddSource(run_loop, window, kCFRunLoopDefaultMode);
                CFRetain(run_loop);
                CFRetain(window);
                (run_loop, window)
            };
            let display = Waker { run_loop, source: window };
            let drawing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let still = drawing.clone();
            let display_link = std::thread::spawn(move || {
                while still.load(Ordering::SeqCst) {
                    display.wake();
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            });

            let event_loop = EventLoop::new().unwrap();
            let waker = event_loop.waker();
            let (to_main, inputs) = mpsc::channel();
            let (prompts, from_main) = mpsc::channel::<Prompt>();
            let (building, build_started) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                from_main.recv().unwrap();
                to_main.send(Message::Input("build".to_string())).unwrap();
                waker.wake();
                // Typed ahead, while the build runs.
                build_started.recv().unwrap();
                to_main.send(Message::Input("inside".to_string())).unwrap();
                waker.wake();
                // One prompt for both: `inside` is evaluated as soon as the
                // build is done, before the loop next waits.
                from_main.recv().unwrap();
                to_main.send(Message::Quit).unwrap();
                waker.wake();
            });
            let log = RefCell::new(Vec::new());
            let eval = |input: &str| {
                log.borrow_mut().push(format!("start {input}"));
                if input == "build" {
                    let before = DRAWN.load(Ordering::SeqCst);
                    building.send(()).unwrap();
                    // As the bridge waits for Cargo: until the window has
                    // been drawn a few times, however slowly the machine
                    // schedules the display link's thread. Without the
                    // event loop going on, it never is, and the wait ends
                    // at its limit.
                    let drawn = || DRAWN.load(Ordering::SeqCst) - before;
                    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while drawn() < 3 && std::time::Instant::now() < limit {
                        keep_drawing();
                    }
                    log.borrow_mut().push(format!("drawn while building: {}", drawn() >= 3));
                }
                log.borrow_mut().push(format!("end {input}"));
            };
            let prompt = || Prompt { namespace: "user".to_string(), names: Vec::new() };
            event_loop.serve(inputs, &eval, &prompt, prompts);
            reader.join().unwrap();
            drawing.store(false, Ordering::SeqCst);
            display_link.join().unwrap();
            // SAFETY: made above.
            unsafe {
                CFRunLoopSourceInvalidate(window);
                CFRelease(window);
            }
            assert_eq!(
                log.into_inner(),
                ["start build", "drawn while building: true", "end build", "start inside", "end inside"]
            );
        }
    }
}

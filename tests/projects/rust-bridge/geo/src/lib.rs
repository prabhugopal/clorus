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

impl From<(f64, f64)> for Point {
    fn from((x, y): (f64, f64)) -> Self {
        Point { x, y }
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

    /// An iterator that borrows the point: its items, walked in the call.
    pub fn coords(&self) -> std::slice::Iter<'_, f64> {
        std::slice::from_ref(&self.x).iter()
    }

    /// An iterator that borrows the point, from a method generic in its
    /// argument: its items, walked in the call.
    pub fn scaled_coords<T: Into<f64>>(&self, by: T) -> impl Iterator<Item = f64> + '_ {
        let by = by.into();
        [&self.x, &self.y].into_iter().map(move |c| c * by)
    }

    /// A value that borrows the point and is no iterator: Clorus cannot
    /// hold it.
    pub fn view(&self) -> PointView<'_> {
        PointView { point: self }
    }

    /// Generic in what it returns: the program says which type.
    pub fn coordinate<T: From<f32>>(&self) -> T {
        T::from(self.x as f32)
    }

    /// Generic in its argument.
    pub fn label<S: AsRef<str>>(&self, name: S) -> String {
        format!("{}{}", name.as_ref(), self)
    }
}

impl std::ops::Add for Point {
    type Output = Point;
    fn add(self, o: Point) -> Point {
        Point { x: self.x + o.x, y: self.y + o.y }
    }
}

/// The difference of two points is a vector, a type of its own.
impl std::ops::Sub for Point {
    type Output = Offset;
    fn sub(self, o: Point) -> Offset {
        Offset { dx: self.x - o.x, dy: self.y - o.y }
    }
}

impl std::ops::Mul<f64> for Point {
    type Output = Point;
    fn mul(self, k: f64) -> Point {
        Point { x: self.x * k, y: self.y * k }
    }
}

impl std::ops::Neg for Point {
    type Output = Point;
    fn neg(self) -> Point {
        Point { x: -self.x, y: -self.y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Offset {
    pub dx: f64,
    pub dy: f64,
}

impl Offset {
    pub fn length(&self) -> f64 {
        self.dx.hypot(self.dy)
    }
}

/// Counts down to 1: an iterator that cannot be copied, so `seq` takes
/// its items as they are reached.
pub struct Countdown(pub u32);

impl Iterator for Countdown {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        let n = self.0;
        self.0 = n.saturating_sub(1);
        (n > 0).then_some(n)
    }
}

pub fn countdown(n: u32) -> Countdown {
    Countdown(n)
}

/// The path a builder builds, taking it, as it cannot be copied.
/// A view of a point, borrowing it.
pub struct PointView<'a> {
    pub point: &'a Point,
}

/// An iterator borrowing its argument: its items, walked in the call.
pub fn evens(xs: &[i64]) -> impl Iterator<Item = i64> + '_ {
    xs.iter().copied().filter(|x| x % 2 == 0)
}

/// Each `char` of a string argument, borrowed.
pub fn letters(s: &str) -> std::str::Chars<'_> {
    s.chars()
}

pub fn path_of(builder: PathBuilder) -> Path {
    builder.build()
}

/// Built step by step; `build` takes it, as it cannot be copied.
pub struct PathBuilder {
    points: Vec<Point>,
}

pub struct Path {
    pub points: Vec<Point>,
}

/// Fields holding structs: one copied out, one that cannot be.
#[derive(Clone)]
pub struct Segment {
    pub from: Point,
    pub to: Point,
    pub label: String,
}

impl Segment {
    pub fn new(label: &str, from: &Point, to: &Point) -> Segment {
        Segment { from: from.clone(), to: to.clone(), label: label.to_string() }
    }
}

pub struct Route {
    pub path: Path,
}

pub fn route_of(segment: &Segment) -> Route {
    Route { path: Path { points: vec![segment.from.clone(), segment.to.clone()] } }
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
    pub fn points(&self) -> Vec<Point> {
        self.points.clone()
    }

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

// Closures: a Clorus function passed where Rust takes one.

pub fn twice<F: Fn(i64) -> i64>(f: F, x: i64) -> i64 {
    f(f(x))
}

pub fn keep_if(xs: Vec<i64>, keep: impl Fn(&i64) -> bool) -> Vec<i64> {
    xs.into_iter().filter(|x| keep(x)).collect()
}

pub fn sorted_by(mut words: Vec<String>, compare: impl Fn(&String, &String) -> std::cmp::Ordering) -> Vec<String> {
    words.sort_by(|a, b| compare(a, b));
    words
}

pub fn each_below(n: i64, mut each: impl FnMut(i64)) {
    for i in 0..n {
        each(i)
    }
}

pub fn once<T>(make: impl FnOnce() -> T) -> T {
    make()
}

pub fn on_thread(f: impl Fn(i64) -> i64 + Send + 'static) -> i64 {
    std::thread::spawn(move || f(20)).join().unwrap()
}

// Closures in a box or behind a reference, as callback APIs store them.

pub fn boxed(f: Box<dyn Fn(i64) -> i64>, x: i64) -> i64 {
    f(x)
}

pub fn boxed_on_thread(f: Box<dyn Fn(i64) -> i64 + Send + Sync>) -> i64 {
    std::thread::spawn(move || f(4)).join().unwrap()
}

pub fn by_ref(f: &dyn Fn(f64) -> f64) -> f64 {
    f(1.5)
}

pub fn by_mut(n: i64, f: &mut dyn FnMut(i64)) {
    for i in 0..n {
        f(i)
    }
}

pub fn shared(f: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>, words: Vec<String>) -> usize {
    words.iter().filter(|w| f(w)).count()
}

/// Handlers kept to call later, as an event API keeps them.
#[derive(Default)]
pub struct Handlers {
    each: Vec<Box<dyn Fn(String) -> String + Send + Sync>>,
}

impl Handlers {
    pub fn new() -> Handlers {
        Handlers::default()
    }
    pub fn on(&mut self, f: Box<dyn Fn(String) -> String + Send + Sync>) {
        self.each.push(f);
    }
    pub fn fire(&self, event: &str) -> Vec<String> {
        self.each.iter().map(|f| f(event.to_string())).collect()
    }
}

/// A value that is not `Clone`: lent to Clorus code for a call, by `&mut`
/// or by `&`, as a UI framework lends its window and context.
pub struct Counter {
    n: i64,
}

impl Counter {
    pub fn bump(&mut self, by: i64) {
        self.n += by;
    }
    pub fn get(&self) -> i64 {
        self.n
    }
}

/// Runs `f` catching what it raises, as a task pool keeps its threads, then
/// panics: the panic, not what was caught, is what the call raises.
pub fn caught_then_panics(f: impl Fn()) -> String {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f())).is_err();
    panic!("after catching ({caught})");
}

/// A value that can be copied, changed through `&mut`: lent all the same,
/// so the changes reach the value Rust keeps.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    n: i64,
}

impl Tally {
    pub fn add(&mut self, by: i64) {
        self.n += by;
    }
}

pub fn with_tally(f: impl Fn(&mut Tally)) -> i64 {
    let mut tally = Tally::default();
    f(&mut tally);
    f(&mut tally);
    tally.n
}

/// A `&mut` of a number is a copy: Clojure code cannot change a number.
pub fn with_number(f: impl Fn(&mut i64) -> i64) -> i64 {
    let mut n = 20;
    f(&mut n) + n
}

pub fn with_counter(f: impl Fn(&mut Counter)) -> i64 {
    let mut counter = Counter { n: 0 };
    f(&mut counter);
    f(&mut counter);
    counter.n
}

pub fn peek_counter(f: impl Fn(&Counter) -> i64) -> i64 {
    let counter = Counter { n: 41 };
    f(&counter) + 1
}

/// What a lent value is passed on to, as Rust passes it on.
pub fn bump_counter(counter: &mut Counter, by: i64) {
    counter.bump(by);
}

pub fn read_counter(counter: &Counter) -> i64 {
    counter.get()
}

pub fn consume_counter(counter: Counter) -> i64 {
    counter.get()
}

/// A value lent with a lifetime: one passed on could outlive what it
/// borrows, so only its methods are reached, and only those whose value
/// keeps none of its lifetimes; and, as Rust derefs it (as gpui's
/// `Context<'_, V>` to `App`), it is passed where a `Counter` is taken.
pub struct Scope<'a> {
    counter: &'a mut Counter,
}

impl std::ops::Deref for Scope<'_> {
    type Target = Counter;
    fn deref(&self) -> &Counter {
        self.counter
    }
}

impl std::ops::DerefMut for Scope<'_> {
    fn deref_mut(&mut self) -> &mut Counter {
        self.counter
    }
}

pub fn with_scope(f: impl Fn(&mut Scope<'_>) -> i64) -> i64 {
    let mut counter = Counter { n: 1 };
    f(&mut Scope { counter: &mut counter })
}

pub fn peek_scope(f: impl Fn(&Scope<'_>) -> i64) -> i64 {
    let mut counter = Counter { n: 41 };
    f(&Scope { counter: &mut counter })
}

pub fn scope_count(scope: &Scope<'_>) -> i64 {
    scope.counter.get()
}

impl<'a> Scope<'a> {
    pub fn count(&self) -> i64 {
        self.counter.get()
    }
    pub fn bump(&mut self, by: i64) {
        self.counter.bump(by);
    }
    /// A scope borrowing this one: its value keeps the lent lifetime.
    pub fn narrower(&mut self) -> Scope<'_> {
        Scope { counter: self.counter }
    }
}

/// A value lent with a lifetime of what it borrows, not of the call: a
/// method may return what it borrows, as long as that lives.
pub struct Labeled<'a> {
    label: &'a str,
}

/// What a `Labeled` borrows, not `Clone`: one kept past the call would
/// point at what the call frees.
pub struct LabelRef<'a>(&'a str);

impl LabelRef<'_> {
    pub fn len(&self) -> i64 {
        self.0.len() as i64
    }
}

impl<'a> Labeled<'a> {
    pub fn size(&self) -> i64 {
        self.label.len() as i64
    }
    pub fn label_ref(&self) -> LabelRef<'a> {
        LabelRef(self.label)
    }
}

pub fn with_labeled(f: impl Fn(&Labeled<'_>) -> i64) -> i64 {
    let label = String::from("lent label");
    f(&Labeled { label: &label })
}

/// A trait whose method is lent a value.
pub trait Tool {
    fn apply(&self, counter: &mut Counter) -> i64;
}

pub fn use_tool(tool: impl Tool) -> i64 {
    let mut counter = Counter { n: 1 };
    tool.apply(&mut counter) * 100 + counter.n
}

/// A trait whose method is lent a value with a lifetime (as gpui's
/// `render` is lent `Context<'_, V>`), passed where what it derefs to is
/// taken.
pub trait Lens {
    fn look(&self, scope: &mut Scope<'_>) -> i64;
}

pub fn use_lens(lens: impl Lens) -> i64 {
    let mut counter = Counter { n: 1 };
    lens.look(&mut Scope { counter: &mut counter }) * 100 + counter.n
}

/// Parts of a view, of types only Rust makes.
#[derive(Clone)]
pub struct Badge {
    text: String,
}

impl Badge {
    pub fn new(text: &str) -> Badge {
        Badge { text: text.to_string() }
    }
}

#[derive(Clone)]
pub struct Seal;

impl Seal {
    pub fn new() -> Seal {
        Seal
    }
}

pub trait Widget {
    fn draw(&self) -> String;
}

impl Widget for Badge {
    fn draw(&self) -> String {
        format!("[{}]", self.text)
    }
}

impl Widget for Seal {
    fn draw(&self) -> String {
        "(seal)".to_string()
    }
}

/// A widget a closure builds, drawn: the closure's return type is a
/// generic `T` only what it returns says.
pub fn open_widget<T: Widget + 'static>(build: impl FnOnce() -> T) -> String {
    build().draw()
}

/// A view whose parts' types its implementor chooses, as a UI toolkit's
/// `render(&mut self, ...) -> impl IntoElement` does.
pub trait View {
    fn title(&self) -> impl std::fmt::Display;
    fn body(&mut self, depth: usize) -> impl Widget;
}

pub fn show(mut view: impl View) -> String {
    let title = view.title().to_string();
    format!("{title}: {}", view.body(1).draw())
}

pub fn show_all<V: View>(views: Vec<V>) -> Vec<String> {
    views.into_iter().map(show).collect()
}

/// A value lent only to a trait's method, never to a closure.
pub struct Meter {
    reading: f64,
}

impl Meter {
    pub fn read(&self) -> f64 {
        self.reading
    }
}

pub trait Gauge {
    fn show(&self, meter: &Meter) -> String;
}

pub fn gauge(g: impl Gauge) -> String {
    g.show(&Meter { reading: 2.5 })
}

/// A plain function pointer, which holds no Clorus function.
pub fn by_pointer(f: fn(i64) -> i64) -> i64 {
    f(1)
}

impl Point {
    /// Each coordinate, as `f` changes it.
    pub fn map_coords(&mut self, f: impl Fn(f64) -> f64) {
        self.x = f(self.x);
        self.y = f(self.y);
    }
}

/// A trait a Clorus program implements with `reify`: one method required,
/// two with defaults.
pub trait Shape {
    fn area(&self) -> f64;
    fn name(&self) -> String {
        "shape".to_string()
    }
    fn label(&self, prefix: &str) -> String {
        format!("{prefix}{}", self.name())
    }
}

/// A trait with an associated type, and a method taking `&mut self`.
pub trait Source {
    type Item;
    fn pull(&mut self) -> Option<Self::Item>;
}

pub fn area_of(shape: impl Shape) -> f64 {
    shape.area()
}

pub fn describe<T: Shape>(shape: &T) -> String {
    format!("{} of area {}", shape.label("a "), shape.area())
}

pub fn dyn_area(shape: &dyn Shape) -> f64 {
    shape.area()
}

pub fn boxed_name(shape: Box<dyn Shape + Send>) -> String {
    shape.name()
}

pub fn count_all(mut source: impl Source) -> usize {
    let mut n = 0;
    while source.pull().is_some() {
        n += 1;
    }
    n
}

/// Shapes added through a method taking a trait object.
#[derive(Default)]
pub struct Scene {
    total: f64,
}

impl Scene {
    pub fn new() -> Scene {
        Scene::default()
    }
    pub fn add(&mut self, shape: &dyn Shape) {
        self.total += shape.area();
    }
    pub fn total(&self) -> f64 {
        self.total
    }
}

/// Collections of trait objects, and of one generic type.
pub fn total_area(shapes: &[&dyn Shape]) -> f64 {
    shapes.iter().map(|s| s.area()).sum()
}

pub fn names(shapes: Vec<Box<dyn Shape + Send>>) -> Vec<String> {
    shapes.iter().map(|s| s.name()).collect()
}

pub fn largest<T: Shape>(shapes: &[T]) -> f64 {
    shapes.iter().map(|s| s.area()).fold(0.0, f64::max)
}

/// Runs when the library holding this crate is loaded, as a GUI toolkit
/// registering its classes with the OS does: once per process, however
/// many bridge libraries the program loads as it grows (each links the one
/// library of the project's crates), so a registration of a name is never
/// made twice. Counted where every copy would see it, the environment.
#[used]
#[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(target_os = "linux", link_section = ".init_array")]
static ON_LOAD: extern "C" fn() = on_load;

extern "C" fn on_load() {
    std::env::set_var("GEO_LOADS", (loads() + 1).to_string());
}

/// How many times a copy of this crate was loaded into the process.
pub fn loads() -> i64 {
    std::env::var("GEO_LOADS").ok().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Windows as gpui opens them, headless: `open_window`'s view type `V` is
/// known only from the `Entity<V>` its closure's `new` builds, which is
/// known only from what that closure's own closure returns.
pub trait Screen {
    fn render(&mut self, frame: &mut Frame) -> String;
}

pub struct Frame {
    width: i64,
}

impl Frame {
    pub fn width(&self) -> i64 {
        self.width
    }
}

pub struct Entity<V> {
    view: V,
}

#[derive(Default)]
pub struct Ui {
    windows: Vec<String>,
}

impl Ui {
    pub fn new<V: 'static>(&mut self, build: impl FnOnce(&mut Ui) -> V) -> Entity<V> {
        Entity { view: build(self) }
    }

    pub fn open_window<V: Screen + 'static>(
        &mut self,
        title: &str,
        build: impl FnOnce(&mut Frame, &mut Ui) -> Entity<V>,
    ) -> String {
        let mut frame = Frame { width: 80 };
        let mut entity = build(&mut frame, self);
        let shown = format!("{title}: {}", entity.view.render(&mut frame));
        self.windows.push(shown.clone());
        shown
    }

    pub fn windows(&self) -> Vec<String> {
        self.windows.clone()
    }
}

/// Two arguments with different bounds: `Display` first, `Debug` second.
pub fn show_pair<A: std::fmt::Display, B: std::fmt::Debug>(a: A, b: B) -> String {
    format!("{a} {b:?}")
}

/// A reify and another generic argument in one call.
pub fn tag_shape<S: Shape, L: std::fmt::Display>(shape: S, label: L) -> String {
    format!("{label}: {}", shape.area())
}

/// Items a program calls that Rust code would have to import: a trait's
/// function and method (as rand's `SeedableRng` and chrono's `Datelike`),
/// a generic `AsRef<[u8]>` (sha2's `digest`), a closure whose value the
/// call leaves to it (egui's `CentralPanel::show`), and a type whose name
/// is longer than `rustc` prints (sha2's `Sha256`).
pub mod kits {
    /// Made from a seed, as rand's `SeedableRng` makes a generator.
    pub trait Seeded {
        fn seeded(seed: u64) -> Self;
    }

    /// A date's parts, as chrono's `Datelike`.
    pub trait Dated {
        fn year(&self) -> i32;
    }

    pub struct Day {
        year: i32,
    }

    impl Day {
        pub fn new(year: i32) -> Self {
            Day { year }
        }

        /// Private, as chrono's `NaiveDate::year` is: the trait's is the
        /// one a program calls.
        #[allow(dead_code)]
        fn year(&self) -> i32 {
            -1
        }
    }

    impl Dated for Day {
        fn year(&self) -> i32 {
            self.year
        }
    }

    /// A day shown after a prefix it borrows, as chrono's `DelayedFormat`
    /// borrows its format string.
    pub struct Shown<'a> {
        prefix: &'a str,
        year: i32,
    }

    impl std::fmt::Display for Shown<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}{}", self.prefix, self.year)
        }
    }

    impl Day {
        pub fn shown<'a>(&self, prefix: &'a str) -> Shown<'a> {
            Shown { prefix, year: self.year }
        }
    }

    /// A word of a text it borrows, as regex's `Match` borrows the text
    /// searched: no `Display`, so used where it is made, by a chain.
    pub struct Word<'t> {
        text: &'t str,
        start: usize,
        end: usize,
    }

    impl<'t> Word<'t> {
        fn at(text: &'t str, from: usize) -> Option<Word<'t>> {
            let start = from + text[from..].find(|c: char| !c.is_whitespace())?;
            let end = text[start..].find(char::is_whitespace).map_or(text.len(), |n| start + n);
            Some(Word { text, start, end })
        }

        pub fn as_str(&self) -> &'t str {
            &self.text[self.start..self.end]
        }

        pub fn start(&self) -> usize {
            self.start
        }

        /// The next word, if there is one.
        pub fn rest(&self) -> Option<Word<'t>> {
            Word::at(self.text, self.end)
        }
    }

    impl Day {
        /// The first word of `text`, if it has one.
        pub fn first_word<'t>(&self, text: &'t str) -> Option<Word<'t>> {
            Word::at(text, 0)
        }
    }

    impl Seeded for Day {
        fn seeded(seed: u64) -> Self {
            Day { year: seed as i32 }
        }
    }

    /// The sum of the bytes of a string or a byte array.
    pub fn checksum(data: impl AsRef<[u8]>) -> u64 {
        data.as_ref().iter().map(|b| u64::from(*b)).sum()
    }

    /// Lines added by a panel's closure.
    pub struct Sheet {
        lines: Vec<String>,
    }

    impl Sheet {
        pub fn line(&mut self, text: &str) -> usize {
            self.lines.push(text.to_string());
            self.lines.len()
        }
    }

    pub struct Panel;

    impl Panel {
        pub fn new() -> Self {
            Panel
        }

        /// The lines `add` adds; what it returns is its own.
        pub fn show<R>(&self, add: impl FnOnce(&mut Sheet) -> R) -> Vec<String> {
            let mut sheet = Sheet { lines: Vec::new() };
            let _ = add(&mut sheet);
            sheet.lines
        }
    }

    /// Nested to a type longer than `rustc` prints whole.
    pub struct Layered<A, B>(A, B);

    pub type Deep = Layered<Layered<Layered<Layered<Layered<Layered<u8, u16>, Layered<u32, u64>>, Layered<i8, i16>>, Layered<i32, i64>>, Layered<f32, f64>>, Layered<usize, isize>>;

    pub fn deep() -> Deep {
        Layered(Layered(Layered(Layered(Layered(Layered(1, 2), Layered(3, 4)), Layered(5, 6)), Layered(7, 8)), Layered(9.0, 10.0)), Layered(11, 12))
    }

    impl<A, B> Layered<A, B> {
        /// How many layers deep its first side goes.
        pub fn layers(&self) -> usize {
            std::mem::size_of::<A>().min(1) + 5
        }
    }
}

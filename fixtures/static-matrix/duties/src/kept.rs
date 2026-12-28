//! Every normal path ends the value or hands it on

use super::*;

pub fn shadow() {
    let u = up();
    let v = up();
    u.abort();
    v.abort()
}

pub fn replace(slot: &mut Up) {
    mem::replace(slot, up()).abort()
}

pub fn partial(pair: (Up, Up)) {
    let (a, b) = pair;
    a.abort();
    b.abort()
}

pub fn every_turn(n: u8) {
    for i in 0..n {
        let u = up();
        if i == 3 {
            u.abort();
            continue;
        }
        u.abort()
    }
}

pub fn array() {
    let [a, b] = [up(), up()];
    a.abort();
    b.abort()
}

pub fn called() {
    let u = up();
    let f = move || u.abort();
    f()
}

pub fn union(m: ManuallyDrop<Up>) {
    union U {
        a: ManuallyDrop<Up>,
        b: u8,
    }
    let u = U { a: m };
}

pub fn catch_captured() {
    let u = up();
    let _ = catch_unwind(AssertUnwindSafe(move || u.abort()));
}

pub fn panic() {
    let u = up();
    if cond() {
        panic!("x")
    }
    u.abort()
}

pub fn method() {
    struct Holds;
    impl Holds {
        fn end(self, u: Up) {
            u.abort()
        }
    }
}

pub fn dep_keep() {
    matrix_helper::keep(up()).abort()
}

pub fn dep_call() {
    matrix_helper::call(up(), Up::abort)
}

pub fn assoc() {
    struct M;
    impl matrix_helper::Make for M {
        type Out = Up;
        fn make() -> Up {
            up()
        }
    }
    matrix_helper::make_and_give::<M>().abort()
}

pub fn box_value(b: Box<Up>) {
    b.abort()
}

pub fn once_map() {
    let u = up();
    let v = u;
    v.abort()
}

pub fn unwrap_or_else(u: Option<Up>) {
    u.unwrap_or_else(up).abort()
}

pub fn get_or_insert_with(u: &mut Option<Up>) {
    u.get_or_insert_with(up);
}

pub fn dyn_callback(f: &mut dyn FnMut(Up)) {
    f(up())
}

pub fn passes_callback() {
    dyn_callback(&mut |u| u.abort())
}

pub fn with_try_drain(v: Vec<Up>) {
    if let Err(rest) = try_drain(v, |u| u.finish().map(drop)) {
        drain(rest.value, Up::abort)
    }
}

pub fn push(v: &mut Vec<Up>) {
    v.push(up())
}

pub fn pop(v: &mut Vec<Up>) {
    while let Some(u) = v.pop() {
        u.abort()
    }
}

pub fn collect(n: u8) {
    let v: Vec<Up> = (0..n).map(|_| up()).collect();
    drain(v, Up::abort)
}

pub fn vec_macro() {
    drain(vec![up(), up()], Up::abort)
}

pub fn swap(a: &mut Up, b: &mut Up) {
    mem::swap(a, b)
}

pub fn result_map(u: Result<Up, u8>) -> Result<(), u8> {
    u.map(Up::abort)
}

pub fn boxed_field(b: Box<Up>) {
    let u = *b;
    u.abort()
}

pub fn const_value() {
    const S: Up = made();
    let u = S;
    u.abort()
}

pub fn collect_option(n: u8) -> Vec<Up> {
    (0..n).filter(|n| n % 2 == 0).map(|_| up()).collect()
}

pub fn assoc_constant() {
    trait Table4: Sized {
        const END: fn(Self);
    }
    impl Table4 for Up {
        const END: fn(Self) = Up::abort;
    }
    <Up as Table4>::END(up())
}

pub fn into_vec(b: Box<[Up]>) -> Vec<Up> {
    b.into_vec()
}

pub fn deref_box(b: Box<Up>) -> Up {
    *b
}

pub fn boxed_slice(v: Vec<Up>) -> Box<[Up]> {
    v.into_boxed_slice()
}

pub fn option_insert(o: &mut Option<Up>) -> Option<Up> {
    o.replace(up())
}

pub fn insert_remove(v: &mut Vec<Up>, u: Up) {
    v.insert(0, u);
    let u = v.remove(0);
    u.abort()
}

pub fn result_or(r: Result<Up, Up>) {
    match r {
        Ok(u) | Err(u) => u.abort(),
    }
}

pub fn zip_options(a: Option<Up>, b: Option<Up>) {
    if let Some(a) = a {
        a.abort()
    }
    if let Some(b) = b {
        b.abort()
    }
}

pub fn ok_or(o: Option<Up>) -> Result<Up, u8> {
    o.ok_or(3)
}

pub fn swap_items(v: &mut Vec<Up>) {
    v.swap(0, 1);
    v.reverse()
}

pub fn dep_ends_duty() {
    matrix_helper::end_duty(Duty::new())
}

pub fn dep_token() {
    matrix_helper::Token::start().end()
}

pub fn labeled_value(n: u8) {
    let u = 'a: {
        if n == 1 {
            break 'a up();
        }
        up()
    };
    u.abort()
}

pub fn loop_value() {
    let u = loop {
        let u = up();
        if cond() {
            break u;
        }
        u.abort()
    };
    u.abort()
}

pub fn while_let(o: Option<Up>) {
    let mut next = o;
    while let Some(u) = next {
        u.abort();
        next = if cond() { Some(up()) } else { None };
    }
}

pub fn nested(r: Result<Option<Up>, u8>) -> u8 {
    match r {
        Ok(Some(u)) => {
            u.abort();
            1
        }
        Ok(None) => 2,
        Err(e) => e,
    }
}

pub fn block_result() -> Result<Up, u8> {
    let mut u = up();
    match u.send() {
        Ok(()) => Ok(u),
        Err(e) => {
            u.abort();
            Err(e)
        }
    }
}

pub fn shared<T: Clone>(t: &[T]) -> usize {
    t.len()
}

// the type arguments choose the code that receives the value, and no type of the call shows it

pub fn object_of_trait() {
    finish!(Chosen);
    let sink: &dyn Takes<Up> = &Chosen;
    sink.take(up())
}

pub fn object_of_subtrait() {
    finish!(Chosen);
    impl Takes2 for Chosen {}
    let sink: &dyn Takes2 = &Chosen;
    sink.take(up())
}

pub fn object_behind_rc() {
    finish!(Chosen);
    impl Takes2 for Chosen {}
    let sink: Rc<dyn Takes2> = Rc::new(Chosen);
    sink.take(up())
}

pub fn object_from_generic() {
    finish!(Chosen);
    impl Takes2 for Chosen {}
    fn erase<S: Takes2 + 'static>(sink: S) -> Arc<dyn Takes2> {
        Arc::new(sink)
    }
    erase(Chosen).take(up())
}

pub fn object_upcast() {
    finish!(Chosen);
    impl Takes2 for Chosen {}
    let sink: Box<dyn Takes2> = Box::new(Chosen);
    let sink: Box<dyn Takes<Up>> = sink;
    sink.take(up())
}

pub fn object_with_destructor() {
    finish!(Chosen);
    let object: Box<dyn Any> = Box::new(Last(Chosen));
}

pub fn object_of_closure() {
    finish!(Chosen);
    let later: Box<dyn FnOnce()> = Box::new(move || make_for(&Chosen));
    later()
}

pub fn made_in_generic() {
    finish!(Chosen);
    make_for(&Chosen)
}

pub fn made_for_library() {
    finish!(Chosen);
    Some(Chosen).map(make_for_own::<Chosen>);
}

pub fn made_in_two_steps() {
    finish!(Chosen);
    fn start<R: Run>(job: &R) {
        job.run()
    }
    start(&Job(Chosen))
}

pub fn made_in_nested_closure() {
    finish!(Chosen);
    fn start<S: Takes<Up>>(sink: S) -> impl Fn() {
        move || make_for(&sink)
    }
    start(Chosen)()
}

pub fn made_in_destructor() {
    finish!(Chosen);
    let jobs = vec![Last(Chosen)];
}

pub fn made_in_field_destructor() {
    finish!(Chosen);
    struct Jobs {
        all: Vec<Last<Chosen>>,
    }
    let jobs = Jobs { all: Vec::new() };
}

pub fn made_for_associated_type() {
    finish!(Chosen);
    trait Pick {
        type Sink: Takes<Up> + Default;
    }
    struct Picked;
    impl Pick for Picked {
        type Sink = Chosen;
    }
    fn start<P: Pick>() {
        P::Sink::default().take(up())
    }
    start::<Picked>()
}

pub fn made_while_collecting() {
    finish!(Chosen);
    struct Bag;
    impl<S: Takes<Up>> FromIterator<S> for Bag {
        fn from_iter<I: IntoIterator<Item = S>>(all: I) -> Self {
            all.into_iter().for_each(make_for_own);
            Bag
        }
    }
    let bag = [Chosen].into_iter().collect::<Bag>();
}

pub fn made_while_printing() {
    finish!(Chosen);
    impl<S: Takes<Up>> std::fmt::Display for Shown<S> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            make_for(&self.0);
            Ok(())
        }
    }
    struct Shown<S>(S);
    let text = Shown(Chosen).to_string();
}

pub fn made_while_iterating() {
    finish!(Chosen);
    struct Steps<S>(S);
    impl<S: Takes<Up>> Iterator for Steps<S> {
        type Item = u8;
        fn next(&mut self) -> Option<u8> {
            make_for(&self.0);
            None
        }
    }
    let count = Steps(Chosen).count();
}

pub fn made_by_constant() {
    finish!(Chosen);
    struct Table<S>(S);
    impl<S: Takes<Up>> Table<S> {
        const START: fn(&S) = make_for::<S>;
    }
    (Table::<Chosen>::START)(&Chosen)
}

pub fn made_by_constant_object() {
    finish!(Chosen);
    struct Table<S>(S);
    impl<S: Takes<Up> + Default + 'static> Table<S> {
        const START: &'static dyn Run = &Idle::<S>(PhantomData);
    }
    struct Idle<S>(PhantomData<S>);
    impl<S: Takes<Up> + Default> Run for Idle<S> {
        fn run(&self) {
            make_for(&S::default())
        }
    }
    Table::<Chosen>::START.run()
}

pub fn made_by_inline_constant() {
    finish!(Chosen);
    fn start<S: Takes<Up>>(sink: &S) {
        (const { make_for::<S> as fn(&S) })(sink)
    }
    start(&Chosen)
}

pub fn made_by_pointer() {
    finish!(Chosen);
    fn pointer<S: Takes<Up>>() -> fn(&S) {
        make_for::<S>
    }
    pointer()(&Chosen)
}

pub fn made_in_future() {
    finish!(Chosen);
    matrix_helper::block_on(async { make_for(&Chosen) })
}

pub fn made_in_generic_future() {
    finish!(Chosen);
    async fn start<S: Takes<Up>>(sink: S) {
        make_for(&sink)
    }
    matrix_helper::block_on(start(Chosen))
}

pub fn made_in_boxed_future() {
    finish!(Chosen);
    fn start<S: Takes<Up> + 'static>(sink: S) -> Pin<Box<dyn Future<Output = ()>>> {
        Box::pin(async move { make_for(&sink) })
    }
    matrix_helper::block_on(start(Chosen))
}

pub fn made_by_captured_destructor() {
    finish!(Chosen);
    let last = Last(Chosen);
    let future = async move { drop(last) };
}

pub fn made_by_kept_destructor() {
    finish!(Chosen);
    matrix_helper::block_on(async {
        let last = Last(Chosen);
        std::future::ready(()).await;
    })
}

pub fn made_on_a_thread() {
    finish!(Chosen);
    thread::spawn(|| make_for(&Chosen)).join().unwrap()
}

pub fn made_for_a_caught_panic() {
    finish!(Chosen);
    catch_unwind(|| make_for(&Chosen));
}

pub fn made_by_dependency() {
    finish!(Chosen);
    matrix_helper::give(&Chosen)
}

pub fn made_by_dependency_object() {
    finish!(Chosen);
    matrix_helper::object(Chosen).run()
}

pub fn made_for_const_argument() {
    struct Slot<const N: usize>;
    impl Takes<Up> for Slot<1> {
        fn take(&self, u: Up) {
            u.abort()
        }
    }
    fn start<const N: usize>()
    where
        Slot<N>: Takes<Up>,
    {
        Slot::<N>.take(up())
    }
    start::<1>()
}

pub fn lent_while_locked() {
    let lock = Mutex::new(up());
    lock.lock().unwrap().rows.push(1);
    lock.into_inner().unwrap().abort()
}

pub fn future_in_itself() {
    async fn count(n: u8) {
        make_for(&End);
        if n > 0 {
            Box::pin(count(n - 1)).await
        }
    }
    matrix_helper::block_on(count(3))
}

pub fn same_representation(value: Up) {
    // SAFETY: the input and output types are identical
    let value = unsafe { mem::transmute::<Up, Up>(value) };
    value.abort()
}

pub fn empty_constant() -> Option<Up> {
    const NONE: Option<Up> = None;
    NONE
}

pub fn mixed_constant() -> (&'static str, Option<Up>) {
    const START: (&str, Option<Up>) = ("example", Some(made()));
    START
}

pub async fn finished_in_helper() {
    fn complete() {
        Duty::new().fulfil()
    }
    complete();
    std::future::pending::<()>().await;
}

pub fn collect_bytes(v: Vec<u8>) -> Vec<Up> {
    fn open(_: u8) -> Up {
        up()
    }
    v.into_iter().map(open).collect()
}

pub fn collect_ids(v: Vec<u32>) -> Vec<Up> {
    v.into_iter().map(|_| up()).collect()
}

pub fn collect_names(v: Vec<String>) -> Vec<Up> {
    fn open(name: String) -> Up {
        Up {
            rows: name.into_bytes(),
            duty: Duty::new(),
        }
    }
    v.into_iter().map(open).collect()
}

pub fn collect_aligned(v: Vec<(usize, usize, usize, usize)>) -> Vec<Up> {
    v.into_iter().map(|_| up()).collect()
}

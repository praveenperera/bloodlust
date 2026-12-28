//! A normal path drops the value

use super::*;

pub fn plain() {
    let u = up();
}

pub fn wild() {
    let _ = up();
}

pub fn statement() {
    up();
}

pub fn shadow() {
    let u = up();
    let u = up();
    u.abort()
}

pub fn overwrite(slot: &mut Up) {
    *slot = up();
}

pub fn replace(slot: &mut Up) {
    mem::replace(slot, up());
}

pub fn partial(pair: (Up, Up)) {
    pair.0.abort()
}

pub fn if_value(u: Up, c: bool) {
    if c {
        u.abort()
    }
}

pub fn early(u: Up, c: bool) -> u8 {
    if c {
        return 1;
    }
    u.abort();
    2
}

pub fn question() -> Result<u8, u8> {
    let mut u = up();
    u.send()?;
    u.finish()
}

pub fn loop_break(n: u8) {
    for i in 0..n {
        let u = up();
        if i == 3 {
            break;
        }
        u.abort()
    }
}

pub fn loop_continue(n: u8) {
    for i in 0..n {
        let u = up();
        if i == 3 {
            continue;
        }
        u.abort()
    }
}

pub fn unused_argument(_: Up) {}

pub fn match_wild(u: Option<Up>, n: u8) {
    match (u, n) {
        (Some(u), 1) => u.abort(),
        _ => {}
    }
}

pub fn temporary() {
    let n = up().rows.len();
}

pub fn array() {
    let [a, _] = [up(), up()];
    a.abort()
}

pub fn option_replace(slot: &mut Option<Up>) {
    slot.replace(up());
}

pub fn option_assign(slot: &mut Option<Up>) {
    *slot = None;
}

pub fn let_else(u: Result<Up, Up>) {
    let Ok(u) = u else { return };
    u.abort()
}

pub fn labeled() {
    'a: {
        let u = up();
        if cond() {
            break 'a;
        }
        u.abort()
    }
}

pub fn struct_update() {
    struct Two {
        a: Up,
        b: Up,
    }
    let t = Two { a: up(), b: up() };
    t.a.abort()
}

pub fn ref_pattern(u: Option<Up>) {
    if let Some(ref u) = u {
        let _ = u.rows.len();
    }
}

pub fn never_called() {
    let u = up();
    let f = move || u.abort();
}

pub fn maybe_called(c: bool) {
    let u = up();
    let f = move || u.abort();
    if c {
        f()
    }
}

pub fn inside() {
    let f = |u: Up| {};
    f(up())
}

pub fn returned_closure() -> impl FnOnce() {
    let u = up();
    move || {
        let _u = u;
    }
}

pub fn map_drop(v: Option<Up>) {
    v.map(drop);
}

pub fn collect_rc(v: Vec<Up>) -> Vec<Rc<Up>> {
    v.into_iter().map(Rc::new).collect()
}

pub fn fn_pointer() {
    let f: fn(Up) = drop;
    f(up())
}

pub fn and_then(v: Option<Up>) {
    v.and_then(|u| None::<u8>);
}

pub fn object() {
    struct Hole;
    impl Sink for Hole {
        fn take(&self, u: Up) {}
    }
    let s: &dyn Sink = &Hole;
    s.take(up())
}

pub fn rc() {
    let a = Rc::new(up());
}

pub fn deref_raw(p: *mut Up) {
    unsafe { *p = up() }
}

pub fn rc_slice(v: Vec<Up>) -> Rc<[Up]> {
    v.into()
}

pub fn ptr_replace(p: &mut Up) {
    let _ = unsafe { ptr::replace(p, up()) };
}

pub fn static_replaced(slot: &'static Mutex<Option<Up>>) {
    *slot.lock().unwrap() = Some(up());
}

pub fn cell_refuses(slot: &'static OnceLock<Up>) {
    let _ = slot.set(up());
}

pub fn thread_local_ends() {
    thread_local! { static LOCAL: RefCell<Option<Up>> = const { RefCell::new(None) }; }
    LOCAL.with(|s| *s.borrow_mut() = Some(up()))
}

pub fn vec() {
    let v = vec![up()];
}

pub fn clear(v: &mut Vec<Up>) {
    v.clear()
}

pub fn truncate(v: &mut Vec<Up>) {
    v.truncate(1)
}

pub fn retain(v: &mut Vec<Up>) {
    v.retain(|u| u.rows.is_empty())
}

pub fn map_insert(m: &mut HashMap<u8, Up>) {
    m.insert(1, up());
}

pub fn btree(m: &mut BTreeMap<u8, Up>) {
    m.insert(1, up());
}

pub fn take_n(v: Vec<Up>) {
    for u in v.into_iter().take(2) {
        u.abort()
    }
}

pub fn drain_range(v: &mut Vec<Up>) {
    v.drain(..);
}

pub fn deque(v: &mut VecDeque<Up>) {
    v.pop_front();
}

pub fn index_assign(v: &mut Vec<Up>) {
    v[0] = up()
}

pub fn filter(v: Vec<Up>) -> Vec<Up> {
    v.into_iter().filter(|u| u.rows.is_empty()).collect()
}

pub fn zip(v: Vec<Up>, n: Vec<u8>) {
    for (u, _) in v.into_iter().zip(n) {
        u.abort()
    }
}

pub fn nth(v: Vec<Up>) {
    if let Some(u) = v.into_iter().nth(3) {
        u.abort()
    }
}

pub fn spawn() {
    let u = up();
    thread::spawn(move || u.abort());
}

pub fn spawn_result() {
    let _ = thread::spawn(|| up());
}

pub fn channel() {
    let (t, r) = mpsc::channel();
    let _ = t.send(up());
}

pub fn after_catch() {
    let u = up();
    let _ = catch_unwind(|| {});
}

pub fn catch_result() {
    let _ = catch_unwind(up);
}

pub fn catch_inside() {
    let _ = catch_unwind(|| {
        let u = up();
    });
}

pub fn catch_captured() {
    let u = up();
    let _ = catch_unwind(AssertUnwindSafe(move || {
        let _u = u;
    }));
}

pub fn join() {
    let _ = thread::spawn(up).join();
}

pub fn mutex(m: &Mutex<Option<Up>>) {
    *m.lock().unwrap() = None
}

pub fn mutex_owned() {
    let m = Mutex::new(up());
}

pub fn other_drop() {
    struct Losing;
    impl Drop for Losing {
        fn drop(&mut self) {
            let u = up();
        }
    }
    let l = Losing;
}

pub fn const_fn() {
    const MAKE: fn() -> Up = up;
    MAKE();
}

pub fn const_drop() {
    const LOSE: fn(Up) = drop::<Up>;
    LOSE(up())
}

pub fn method() {
    struct Holds;
    impl Holds {
        fn lose(self, u: Up) {}
    }
}

pub fn default() {
    trait Default2 {
        fn lose(&self, u: Up) {}
    }
}

pub fn macro_of_library() {
    matrix_helper::lose!(up());
}

pub fn own_macro() {
    macro_rules! mine {
        ($u:expr) => {{
            let _x = $u;
        }};
    }
    mine!(up())
}

pub fn dep_eat() {
    matrix_helper::eat(up())
}

pub fn dep_maybe_call(c: bool) {
    matrix_helper::maybe_call(up(), c, Up::abort)
}

pub fn inline_eat() {
    matrix_helper::inline_eat(up())
}

pub fn assoc() {
    struct M;
    impl matrix_helper::Make for M {
        type Out = Up;
        fn make() -> Up {
            up()
        }
    }
    matrix_helper::make_and_drop::<M>()
}

pub fn generic() {
    fn eat<T>(_: T) {}
    eat(up())
}

pub fn generic_deep() {
    fn eat_whole<T>(t: T) {
        let whole = Some(t);
    }
    eat_whole(up())
}

pub fn generic_holder<T>(t: T, u: Up) {}

pub fn iterator() {
    fn assoc<I: Iterator>(mut i: I) {
        i.next();
    }
    assoc(std::iter::once(up()))
}

pub fn dyn_iterator(i: &mut dyn Iterator<Item = Up>) {
    i.next();
}

pub fn replace_with_default<T: Default>(slot: &mut T, u: &mut Option<Up>) {
    mem::take(u);
}

pub fn cell(c: &Cell<Option<Up>>) {
    c.set(None)
}

pub fn refcell(c: &RefCell<Option<Up>>) {
    c.borrow_mut().take();
}

pub fn oncecell(c: &OnceCell<Up>) {
    let _ = c.set(up());
}

pub fn swap(a: &mut Option<Up>) {
    let mut b = None;
    mem::swap(a, &mut b)
}

pub fn box_drop(b: Box<Up>) {}

pub fn unfinished() {
    let _ = Unfinished {
        value: up(),
        error: 1,
    };
}

pub fn queue(q: Queue<Up>) {
    q.into_rest();
}

pub fn scoped_result() {
    thread::scope(|s| {
        s.spawn(|| up());
    })
}

pub fn scoped_inside() {
    thread::scope(|s| {
        s.spawn(|| {
            let u = up();
        });
    })
}

pub fn builder() {
    let _ = thread::Builder::new().spawn(|| {
        let u = up();
    });
}

pub fn lazy_map() {
    let _ = std::iter::once(up()).map(Up::abort);
}

pub fn assign_in_loop(n: u8) {
    let mut last = up();
    for _ in 0..n {
        last = up();
    }
    last.abort()
}

pub fn box_assign(b: &mut Box<Up>) {
    **b = up()
}

pub fn tuple_index() {
    let t = (up(), 1);
    let n = t.1;
}

pub fn match_guard(u: Option<Up>, c: bool) {
    match u {
        Some(u) if c => u.abort(),
        Some(_) => {}
        None => {}
    }
}

pub fn unwrap_or(u: Option<Up>) {
    u.unwrap_or(up()).abort()
}

pub fn get_or_insert(u: &mut Option<Up>) {
    u.get_or_insert(up());
}

pub fn catch_then_drop() {
    let u = up();
    if catch_unwind(|| {
        if cond() {
            panic!()
        }
    })
    .is_err()
    {
        return;
    }
    u.abort()
}

pub fn catch_in_drop() {
    struct Unwinder;
    impl Drop for Unwinder {
        fn drop(&mut self) {
            let _ = catch_unwind(|| {
                let u = up();
            });
        }
    }
    let g = Unwinder;
    if cond() {
        panic!()
    }
}

pub fn spawn_in_drop() {
    struct Spawner;
    impl Drop for Spawner {
        fn drop(&mut self) {
            if thread::panicking() {
                let _ = thread::spawn(|| {
                    let u = up();
                });
            }
        }
    }
    let g = Spawner;
    panic!()
}

pub fn const_block() {
    const {
        let u: Option<Up> = None;
        let _ = 1;
    };
    let f = const { drop::<Up> as fn(Up) };
    f(up())
}

pub fn generic_drop_forgets() {
    struct Gen<T>(Option<T>);
    impl<T> Drop for Gen<T> {
        fn drop(&mut self) {
            mem::forget(self.0.take())
        }
    }
    let g = Gen(Some(up()));
}

pub fn static_table() {
    struct Table2 {
        on_end: fn(Up),
    }
    static TABLE: Table2 = Table2 { on_end: |u| {} };
    (TABLE.on_end)(up())
}

pub fn replaced_in_method() {
    trait Step {
        fn next(self) -> Self;
    }
    impl Step for Up {
        fn next(self) -> Self {
            up()
        }
    }
    up().next().abort()
}

pub fn passes_callback() {
    kept::dyn_callback(&mut |u| {})
}

pub fn box_any_downcast() {
    let b: Box<dyn Any> = Box::new(1u8);
    if let Ok(u) = b.downcast::<Up>() {
        (*u).abort()
    }
}

pub fn pin() {
    let p = Box::pin(up());
}

pub fn cow_slice() {
    let b: Box<[Up]> = Box::new([up(), up()]);
}

pub fn weak_cycle() {
    struct N {
        me: RefCell<Option<Rc<N>>>,
        u: Up,
    }
    let n = Rc::new(N {
        me: RefCell::new(None),
        u: up(),
    });
}

pub fn foreign_abi() {
    extern "C" fn end(u: Box<Up>) {}
    end(Box::new(up()))
}

pub fn sort(v: &mut Vec<Up>) {
    v.dedup_by(|a, b| a.rows == b.rows)
}

pub fn binary_heap(h: &mut BinaryHeap<u8>, u: Up) {
    h.clear();
}

pub fn with_try_drain(v: Vec<Up>) {
    let _ = try_drain(v, |u| u.finish().map(drop));
}

pub fn const_value() {
    const S: Up = made();
    let u = S;
}

pub fn heap(h: BinaryHeap<u8>, v: Vec<Up>) -> Vec<Vec<Up>> {
    v.into_iter().map(|u| vec![u]).take(1).collect()
}

pub fn assoc_default() {
    trait Table3: Sized {
        const END: fn(Self) = drop::<Self>;
    }
    impl Table3 for Up {}
    <Up as Table3>::END(up())
}

pub fn pin_rc(b: Box<Up>) {
    let r = std::cell::LazyCell::<Up>::new(|| up());
}

pub fn write_box(b: Box<MaybeUninit<Up>>) {
    Box::write(b, up());
}

pub fn linked(l: &mut LinkedList<Up>) {
    l.pop_front();
}

pub fn array_map() {
    [up(), up()].map(|u| ());
}

pub fn map_err(r: Result<Up, Up>) -> Result<Up, ()> {
    r.map_err(|_| ())
}

pub fn ok(r: Result<Up, Up>) -> Option<Up> {
    r.ok()
}

pub fn dep_eats_duty() {
    matrix_helper::eat_duty(Duty::new())
}

pub fn dep_token() {
    let t = matrix_helper::Token::start();
}

pub fn dep_static_eater() {
    (matrix_helper::EATER)(Duty::new())
}

pub fn dep_boxed_eater() {
    matrix_helper::eater::<Up>()(up())
}

pub fn dep_fn_eater() {
    matrix_helper::eater_fn::<Up>()(up())
}

pub fn dep_guard_drops() {
    let g = matrix_helper::Guard(Some(up()), drop);
}

pub fn dep_default_method() {
    struct J;
    impl matrix_helper::Job for J {
        type State = Up;
        fn start(&self) -> Up {
            up()
        }
    }
    matrix_helper::Job::run(&J)
}

pub fn dep_iterator(v: Vec<Up>) {
    let _ = matrix_helper::all(v);
}

pub fn manual_future() {
    struct Fut(Option<Up>);
    impl std::future::Future for Fut {
        type Output = u8;
        fn poll(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context) -> std::task::Poll<u8> {
            std::task::Poll::Ready(1)
        }
    }
    matrix_helper::block_on(Fut(Some(up())));
}

pub fn once_called() {
    static O: std::sync::Once = std::sync::Once::new();
    let u = up();
    O.call_once(move || drop(u))
}

pub fn from_fn() {
    let u = up();
    let mut u = Some(u);
    let i = std::iter::from_fn(move || u.take());
}

pub fn drop_in_place(p: *mut Up) {
    unsafe { ptr::drop_in_place(p) }
}

pub fn assume_init_drop(m: &mut MaybeUninit<Up>) {
    unsafe { m.assume_init_drop() }
}

pub fn manually_drop_drop(m: &mut ManuallyDrop<Up>) {
    unsafe { ManuallyDrop::drop(m) }
}

pub fn option_insert(o: &mut Option<Up>) {
    o.insert(up());
}

pub fn arc_param(a: Arc<Mutex<Option<Up>>>) {}

pub fn sender_param(a: mpsc::Sender<Up>) {}

pub fn stored_closure() {
    struct Lazy<F: FnOnce()>(Option<F>);
    impl<F: FnOnce()> Lazy<F> {
        fn run(mut self) {
            if let Some(f) = self.0.take() {
                f()
            }
        }
    }
    let u = up();
    let l = Lazy(Some(move || u.abort()));
}

pub fn operator() {
    struct Sum(Up);
    impl std::ops::Add for Sum {
        type Output = Sum;
        fn add(self, o: Sum) -> Sum {
            self
        }
    }
    (Sum(up()) + Sum(up())).0.abort()
}

pub fn upcast(u: Up) {
    trait Base {
        fn go(self: Box<Self>);
    }
    trait Sub2: Base {}
    impl Base for Up {
        fn go(self: Box<Self>) {}
    }
    impl Sub2 for Up {}
    let b: Box<dyn Sub2> = Box::new(u);
    let b: Box<dyn Base> = b;
    b.go()
}

pub fn uninit_then_set(c: bool) {
    let u;
    if c {
        u = up();
        let _r = &u;
    }
}

pub fn static_mut() {
    static mut RAW: Option<Up> = None;
    unsafe { RAW = Some(up()) }
}

pub fn async_closure() {
    let u = up();
    let f = async move || {
        let _r = &u;
    };
}

pub fn deref_mut(b: &mut std::sync::MutexGuard<Up>) {
    **b = up()
}

pub fn iter_last(v: Vec<Up>) -> Option<Up> {
    v.into_iter().last()
}

pub fn const_array() {
    const A: [Option<Up>; 2] = [const { None }; 2];
    let mut a = A;
    a[0] = Some(up());
}

pub fn binding_at(u: Option<Up>) {
    match u {
        x @ Some(_) => {}
        None => {}
    }
}

pub fn closure_returning() {
    let f = || up();
    f();
}

pub fn recursion(u: Up, n: u8) {
    if n == 0 {
        return;
    }
    recursion(up(), n - 1);
    u.abort()
}

pub fn generic_thread() {
    fn generic<T: Send + 'static>(t: T) {
        let _ = thread::spawn(move || drop(t));
    }
    generic(up())
}

// the type arguments choose the code that receives the value, and no type of the call shows it

pub fn object_of_trait() {
    discard!(Chosen);
    let sink: &dyn Takes<Up> = &Chosen;
    sink.take(up())
}

pub fn object_of_subtrait() {
    discard!(Chosen);
    impl Takes2 for Chosen {}
    let sink: &dyn Takes2 = &Chosen;
    sink.take(up())
}

pub fn object_behind_rc() {
    discard!(Chosen);
    impl Takes2 for Chosen {}
    let sink: Rc<dyn Takes2> = Rc::new(Chosen);
    sink.take(up())
}

pub fn object_from_generic() {
    discard!(Chosen);
    impl Takes2 for Chosen {}
    fn erase<S: Takes2 + 'static>(sink: S) -> Arc<dyn Takes2> {
        Arc::new(sink)
    }
    erase(Chosen).take(up())
}

pub fn object_upcast() {
    discard!(Chosen);
    impl Takes2 for Chosen {}
    let sink: Box<dyn Takes2> = Box::new(Chosen);
    let sink: Box<dyn Takes<Up>> = sink;
    sink.take(up())
}

pub fn object_with_destructor() {
    discard!(Chosen);
    let object: Box<dyn Any> = Box::new(Last(Chosen));
}

pub fn object_of_closure() {
    discard!(Chosen);
    let later: Box<dyn FnOnce()> = Box::new(move || make_for(&Chosen));
    later()
}

pub fn made_in_generic() {
    discard!(Chosen);
    make_for(&Chosen)
}

pub fn made_for_library() {
    discard!(Chosen);
    Some(Chosen).map(make_for_own::<Chosen>);
}

pub fn made_in_two_steps() {
    discard!(Chosen);
    fn start<R: Run>(job: &R) {
        job.run()
    }
    start(&Job(Chosen))
}

pub fn made_in_nested_closure() {
    discard!(Chosen);
    fn start<S: Takes<Up>>(sink: S) -> impl Fn() {
        move || make_for(&sink)
    }
    start(Chosen)()
}

pub fn made_in_destructor() {
    discard!(Chosen);
    let jobs = vec![Last(Chosen)];
}

pub fn made_in_field_destructor() {
    discard!(Chosen);
    struct Jobs {
        all: Vec<Last<Chosen>>,
    }
    let jobs = Jobs { all: Vec::new() };
}

pub fn made_for_associated_type() {
    discard!(Chosen);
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
    discard!(Chosen);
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
    discard!(Chosen);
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
    discard!(Chosen);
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
    discard!(Chosen);
    struct Table<S>(S);
    impl<S: Takes<Up>> Table<S> {
        const START: fn(&S) = make_for::<S>;
    }
    (Table::<Chosen>::START)(&Chosen)
}

pub fn made_by_constant_object() {
    discard!(Chosen);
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
    discard!(Chosen);
    fn start<S: Takes<Up>>(sink: &S) {
        (const { make_for::<S> as fn(&S) })(sink)
    }
    start(&Chosen)
}

pub fn made_by_pointer() {
    discard!(Chosen);
    fn pointer<S: Takes<Up>>() -> fn(&S) {
        make_for::<S>
    }
    pointer()(&Chosen)
}

pub fn made_in_future() {
    discard!(Chosen);
    matrix_helper::block_on(async { make_for(&Chosen) })
}

pub fn made_in_generic_future() {
    discard!(Chosen);
    async fn start<S: Takes<Up>>(sink: S) {
        make_for(&sink)
    }
    matrix_helper::block_on(start(Chosen))
}

pub fn made_in_boxed_future() {
    discard!(Chosen);
    fn start<S: Takes<Up> + 'static>(sink: S) -> Pin<Box<dyn Future<Output = ()>>> {
        Box::pin(async move { make_for(&sink) })
    }
    matrix_helper::block_on(start(Chosen))
}

pub fn made_by_captured_destructor() {
    discard!(Chosen);
    let last = Last(Chosen);
    let future = async move { drop(last) };
}

pub fn made_by_kept_destructor() {
    discard!(Chosen);
    matrix_helper::block_on(async {
        let last = Last(Chosen);
        std::future::ready(()).await;
    })
}

pub fn made_on_a_thread() {
    discard!(Chosen);
    thread::spawn(|| make_for(&Chosen)).join().unwrap()
}

pub fn made_for_a_caught_panic() {
    discard!(Chosen);
    catch_unwind(|| make_for(&Chosen));
}

pub fn made_by_dependency() {
    discard!(Chosen);
    matrix_helper::give(&Chosen)
}

pub fn made_by_dependency_object() {
    discard!(Chosen);
    matrix_helper::object(Chosen).run()
}

pub fn made_for_type_parameter() {
    trait Anything {
        fn take<T>(&self, value: T) {}
    }
    struct Null;
    impl Anything for Null {}
    fn start<S: Anything>(sink: &S) {
        sink.take(up())
    }
    start(&Null)
}

pub fn made_for_const_argument() {
    struct Slot<const N: usize>;
    impl Takes<Up> for Slot<0> {
        fn take(&self, u: Up) {}
    }
    fn start<const N: usize>()
    where
        Slot<N>: Takes<Up>,
    {
        Slot::<N>.take(up())
    }
    start::<0>()
}

pub fn made_by_dependency_default() {
    struct Null;
    impl matrix_helper::TakesAny for Null {}
    matrix_helper::give_any(&Null)
}

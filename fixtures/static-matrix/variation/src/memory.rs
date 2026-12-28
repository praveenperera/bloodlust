//! Addresses and bytes without a value, which no call has to name

use std::{
    alloc::{AllocError, Allocator, Global, Layout},
    cell::Cell,
    collections::BTreeSet,
    fmt::{self, Debug},
    mem::{MaybeUninit, transmute},
    ptr::{self, NonNull},
    rc::Rc,
};

use bl::contract;

/// Value with three bytes that belong to no field
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Padded {
    kind: u8,
    value: u32,
}

/// Value whose fields fill every byte
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Packed {
    low: u16,
    high: u16,
    value: u32,
}

/// Two views of the same bytes
#[repr(C)]
pub union Bits {
    value: Padded,
    bytes: [u8; 8],
}

/// Handle that compares by its address
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Handle(NonNull<u32>);

/// Follows a pointer without a look at its address
#[contract(effects(), deterministic)]
pub fn address_follow(values: &[u32; 4]) -> Option<u32> {
    let start = values.as_ptr();
    // SAFETY: the pointer leads to the first of four values
    unsafe { start.as_ref() }.copied()
}

/// Shows an address as a number
#[contract(effects(), deterministic)]
pub fn address_cast(value: &u32) -> usize {
    ptr::from_ref(value) as usize
}

/// Shows an address through a method
#[contract(effects(), deterministic)]
pub fn address_method(value: &u32) -> usize {
    ptr::from_ref(value).addr()
}

/// Shows an address without a cast
#[contract(effects(), deterministic)]
pub fn address_transmute(value: &u32) -> usize {
    // SAFETY: a thin reference is as large as a `usize`
    unsafe { transmute(value) }
}

/// Reads the memory of a reference as a number
#[contract(effects(), deterministic)]
pub fn address_behind_pointer(value: &u32) -> usize {
    // SAFETY: a thin reference is as large as a `usize`
    unsafe { (&raw const value).cast::<usize>().read() }
}

/// Shows the address of a function
#[contract(effects(), deterministic)]
pub fn address_function(callback: fn(u32) -> u32) -> bool {
    callback as usize & 15 == 0
}

/// Prints an address
#[contract(effects(), deterministic)]
pub fn address_print(value: &u32) -> String {
    format!("{value:p}")
}

/// Compares two addresses
#[contract(effects(), deterministic)]
pub fn address_equal(left: &u32, right: &u32) -> bool {
    ptr::eq(left, right)
}

/// Compares two values behind addresses
#[contract(effects(), deterministic)]
pub fn value_equal(left: &u32, right: &u32) -> bool {
    left == right
}

/// Asks whether two owners share a value
#[contract(effects(), deterministic)]
pub fn address_rc(left: &Rc<u32>, right: &Rc<u32>) -> bool {
    Rc::ptr_eq(left, right)
}

/// Asks how far the next aligned place is
#[contract(effects(), deterministic)]
pub fn address_align(bytes: &[u8]) -> usize {
    bytes.as_ptr().align_offset(16)
}

/// Splits bytes where the alignment of their address allows it
#[contract(effects(), deterministic)]
pub fn address_align_to(bytes: &[u8]) -> usize {
    // SAFETY: every pattern of bytes is a valid `u64`
    unsafe { bytes.align_to::<u64>() }.0.len()
}

/// Sorts by address
#[contract(effects(), deterministic)]
pub fn address_sort(handles: &mut [Handle]) {
    handles.sort_unstable();
}

/// Compares lists of addresses, where the library compares the elements
#[contract(effects(), deterministic)]
pub fn address_lists(left: &[NonNull<u32>], right: &[NonNull<u32>]) -> bool {
    left == right
}

/// Looks for an address with a callback
#[contract(effects(), deterministic)]
pub fn address_position(handles: &[NonNull<u32>], handle: NonNull<u32>) -> Option<usize> {
    handles.iter().position(|other| *other == handle)
}

/// Looks for an address in an ordered set
#[contract(effects(), deterministic)]
pub fn address_set(handles: &BTreeSet<Handle>, handle: Handle) -> bool {
    handles.contains(&handle)
}

/// Asks whether a pointer from the caller leads anywhere
#[contract(effects(), deterministic)]
pub fn null(value: *const u32) -> bool {
    value.is_null()
}

/// Moves a pointer by a fixed distance and asks whether it arrived at address zero
#[contract(effects(), deterministic)]
pub fn null_after_move(value: &u32) -> bool {
    ptr::from_ref(value).wrapping_byte_sub(4096).is_null()
}

/// Moves a pointer and lets the type of a non-null pointer ask
#[contract(effects(), deterministic)]
pub fn null_in_option(value: &mut u32) -> bool {
    NonNull::new(ptr::from_mut(value).wrapping_sub(1024)).is_none()
}

/// Turns a value without gaps into bytes
#[contract(effects(), deterministic)]
pub fn bytes_packed(value: Packed) -> [u8; 8] {
    // SAFETY: the fields fill every byte
    unsafe { transmute(value) }
}

/// Turns a value with gaps into bytes
#[contract(effects(), deterministic)]
pub fn bytes_padded(value: Padded) -> [MaybeUninit<u8>; 8] {
    // SAFETY: a byte in the result may be without a value
    unsafe { transmute(value) }
}

/// Looks at the bytes of a value with gaps
#[contract(effects(), deterministic)]
pub fn bytes_view(value: &Padded) -> &[MaybeUninit<u8>] {
    let start = ptr::from_ref(value).cast();
    // SAFETY: the slice covers one value, and its bytes may be without a value
    unsafe { std::slice::from_raw_parts(start, size_of::<Padded>()) }
}

/// Reads one byte of a union
#[contract(effects(), deterministic)]
pub fn bytes_union(value: &Bits) -> u8 {
    // SAFETY: the first byte always has a value
    unsafe { value.bytes[0] }
}

/// Writes a value with gaps over a buffer
#[contract(effects(), deterministic)]
pub fn bytes_buffer(value: Padded) -> [MaybeUninit<u8>; 8] {
    let mut buffer = [MaybeUninit::new(0); 8];
    // SAFETY: the buffer is as large as the value
    unsafe {
        buffer.as_mut_ptr().cast::<Padded>().write_unaligned(value);
    }
    buffer
}

/// Prints the fields of a value with gaps
#[contract(effects(), deterministic)]
pub fn fields(value: &Padded) -> [u32; 2] {
    [u32::from(value.kind), value.value]
}

/// Allocator that looks at a block before it gives it back
pub struct Curious(Cell<u8>);

// SAFETY: every operation goes to the global allocator with the same arguments
unsafe impl Allocator for &Curious {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        Global.allocate(layout)
    }

    unsafe fn deallocate(&self, block: NonNull<u8>, layout: Layout) {
        // SAFETY: the vector below filled the block, and the caller hands it over
        unsafe {
            self.0.set(block.read());
            Global.deallocate(block, layout);
        }
    }
}

/// Fills storage with an address that the allocator reads as a byte
#[contract(effects(), deterministic)]
pub fn curious_storage(storage: &Curious, value: &'static u32) -> u8 {
    let mut values = Vec::new_in(storage);
    values.push(value);
    drop(values);
    storage.0.get()
}

struct Place<'a>(&'a u32);

impl Debug for Place<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Pointer::fmt(&self.0, f)
    }
}

/// Prints an address from a callback of the formatter
#[contract(effects(), deterministic)]
pub fn address_debug(value: &u32) -> String {
    format!("{:?}", Place(value))
}

/// Keeps the length while changing the element type
#[contract(effects(), deterministic)]
pub fn wide_length(bytes: &[u8]) -> usize {
    (ptr::from_ref(bytes) as *const [i8]).len()
}

/// Reads two addresses as an address and a length
#[contract(effects(), deterministic)]
pub fn wide_length_from_address(byte: &u8) -> usize {
    let p = ptr::from_ref(byte);
    // SAFETY: both words are initialized and a raw slice pointer permits any length
    let wide: *const [u8] = unsafe { transmute([p, p]) };
    wide.len()
}

/// Reads a length through a cast of the storage
#[contract(effects(), deterministic)]
pub fn wide_cast(byte: &u8) -> usize {
    let p = ptr::from_ref(byte);
    let pair = [p, p];
    // SAFETY: both words are aligned and initialized, and no slice is formed
    unsafe { (&raw const pair).cast::<*const [u8]>().read() }.len()
}

union Wide {
    pair: [*const u8; 2],
    slice: *const [u8],
}

/// Changes the view through a union
#[contract(effects(), deterministic)]
pub fn wide_union(byte: &u8) -> usize {
    let view = Wide { pair: [byte, byte] };
    // SAFETY: both words are initialized, and no slice is formed
    unsafe { view.slice }.len()
}

static ITEM: u32 = 9;
static LINK: &u32 = &ITEM;
const DISGUISED: *const usize = (&raw const LINK).cast();

/// Reads a fixed value through two links
#[contract(effects(), deterministic)]
pub fn constant_links() -> u32 {
    const LINKS: &[&u32] = &[LINK, &ITEM];
    *LINKS[0]
}

/// Hides a pointer cast in a constant
#[contract(effects(), deterministic)]
pub fn constant_cast() -> usize {
    // SAFETY: LINK occupies one initialized word with the alignment of usize
    unsafe { DISGUISED.read() }
}

/// Keeps the address in storage with no declared pointer
#[contract(effects(), deterministic)]
pub fn constant_bytes() -> usize {
    // SAFETY: the destination can hold any bit pattern
    const WORD: MaybeUninit<usize> = unsafe { transmute(&ITEM) };
    // SAFETY: the address fills the word
    unsafe { WORD.assume_init() }
}

fn read_word(word: *const usize) -> usize {
    // SAFETY: callers supply a pointer to one initialized word
    unsafe { word.read() }
}

type ReadLink = fn(*const *const u32) -> usize;
// SAFETY: both arguments are thin pointers and the result type is unchanged
const CHANGED: ReadLink = unsafe { transmute::<fn(*const usize) -> usize, ReadLink>(read_word) };

/// Calls an address reader through another signature
#[contract(effects(), deterministic)]
pub fn constant_call(value: &u32) -> usize {
    let link = ptr::from_ref(value);
    CHANGED(&raw const link)
}

/// Needs a known target even without the variation clause
#[contract(effects())]
pub fn constant_field(value: &u32) -> usize {
    const TABLE: (u32, ReadLink) = (1, CHANGED);
    let link = ptr::from_ref(value);
    (TABLE.1)(&raw const link)
}

/// Widens safety and instantiates a lifetime without changing the argument
#[contract(effects(), deterministic)]
pub fn constant_safe(value: &u32) -> u32 {
    fn load(value: &u32) -> u32 {
        *value
    }
    const LOAD: unsafe fn(&u32) -> u32 = load;
    // SAFETY: the target is a safe function
    unsafe { LOAD(value) }
}

/// Neighbors with the same size and different contents
#[repr(C)]
pub struct Node<'a> {
    count: usize,
    next: &'a u32,
}

/// Keeps a typed reference to one field
#[contract(effects(), deterministic)]
pub fn field_value(node: &Node<'_>) -> usize {
    node.count
}

/// Moves within an array whose elements all hold numbers
#[contract(effects(), deterministic)]
pub fn field_numbers(pair: &[usize; 2]) -> usize {
    // SAFETY: the second element is initialized and in the array
    unsafe { pair.as_ptr().add(1).read() }
}

/// Moves a raw pointer out of its field without a cast
#[contract(effects(), deterministic)]
pub fn neighbor(node: &Node<'_>) -> usize {
    let start = ptr::from_ref(node);
    // SAFETY: both fields are initialized words of the same size and alignment
    unsafe { (&raw const (*start).count).add(1).read() }
}

/// Passes the field pointer through NonNull
#[contract(effects(), deterministic)]
pub fn neighbor_nonnull(node: &Node<'_>) -> usize {
    let start = ptr::from_ref(node);
    // SAFETY: both initialized fields belong to the same live node
    unsafe {
        let field = NonNull::new_unchecked((&raw const (*start).count).cast_mut());
        field.byte_add(size_of::<usize>()).read()
    }
}

/// Returns a pointer that can move to another field
#[contract(effects(), deterministic)]
pub fn field_escape(node: &Node<'_>) -> *const usize {
    &raw const node.count
}

/// The library returns a pointer into a block that also contains the counts
#[contract(effects(), deterministic)]
pub fn field_library(value: &Rc<u32>) -> *const u32 {
    Rc::as_ptr(value)
}

/// Compares compiler type identifiers
#[contract(effects(), deterministic)]
pub fn type_id<T: 'static>() -> bool {
    std::any::TypeId::of::<T>() == std::any::TypeId::of::<u32>()
}

static WORDS: [&str; 3] = ["low", "middle", "high"];

/// Reads an interior element and a suffix from the same allocation
#[contract(effects(), deterministic)]
pub fn table_views() -> usize {
    const MIDDLE: &&str = &WORDS[1];
    const TAIL: &[&str] = WORDS.split_at(1).1;
    MIDDLE.len() + TAIL[1].len()
}

/// Reads a pointer niche inside a tagged result
#[contract(effects(), deterministic)]
pub fn enum_table(index: usize) -> Option<&'static str> {
    static TABLE: [Result<Option<&str>, u32>; 3] = [Ok(Some("text")), Ok(None), Err(7)];
    TABLE[index].ok().flatten()
}

/// The active variant hides an address in a word
#[contract(effects(), deterministic)]
pub fn enum_address() -> Result<MaybeUninit<usize>, &'static str> {
    // SAFETY: the destination can hold any bit pattern
    const HIDDEN: Result<MaybeUninit<usize>, &str> =
        Ok(unsafe { transmute::<&u32, MaybeUninit<usize>>(&ITEM) });
    HIDDEN
}

/// A slice with a header in the same allocation
pub struct Tail {
    head: u32,
    body: [u8],
}

/// Reads the tail after a bounds check
#[contract(effects(), deterministic)]
pub fn read_tail(t: &Tail, i: usize) -> u8 {
    t.body[i]
}

/// Writes the tail after a bounds check
#[contract(effects(), deterministic)]
pub fn write_tail(t: &mut Tail, i: usize) {
    t.body[i] = 1;
}

/// An explicit raw pointer can leave the header
#[contract(effects(), deterministic)]
pub fn tail_header(t: &Tail) -> *const u32 {
    &raw const t.head
}

/// A non-null pointer retains the type of its target
#[contract(effects(), deterministic)]
pub fn non_null_item() -> u32 {
    const POINTER: NonNull<u32> = NonNull::from_ref(&ITEM);
    // SAFETY: the pointer refers to an immutable static
    unsafe { *POINTER.as_ptr() }
}

/// A non-null pointer can still hide a change of type
#[contract(effects(), deterministic)]
pub fn non_null_address() -> NonNull<usize> {
    const HIDDEN: NonNull<usize> = NonNull::from_ref(&LINK).cast();
    HIDDEN
}

/// The method table gives the concrete type of a reference
#[contract(effects(), deterministic)]
pub fn object_size() -> usize {
    const OBJECT: &dyn Debug = &LINK;
    size_of_val(OBJECT)
}

/// The two objects use different layouts and different method tables
#[contract(effects(), deterministic)]
pub fn object_table(i: usize) -> usize {
    static TABLE: [&(dyn Debug + Sync); 2] = [&ITEM, &WORDS];
    size_of_val(TABLE[i])
}

/// The second method table leads to a word that hides an address
#[contract(effects(), deterministic)]
pub fn object_address(i: usize) -> usize {
    // SAFETY: the destination can hold any bit pattern
    const WORD: MaybeUninit<usize> = unsafe { transmute::<&u32, MaybeUninit<usize>>(&ITEM) };
    const OBJECTS: &[&dyn Debug] = &[&LINK, &WORD];
    size_of_val(OBJECTS[i])
}

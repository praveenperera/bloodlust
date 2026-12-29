//! Machine code that a compiler rarely writes, next to a neighbor with one change
//!
//! Each function has the C calling convention. Those that can be measured come with a Rust function
//! that calls it

use std::arch::naked_asm;

type Function = extern "C" fn(u64) -> u64;

macro_rules! wrapper {
    ($name:ident _) => {};
    ($name:ident $wrapper:ident) => {
        #[entry]
        #[inline(never)]
        fn $wrapper(n: u64) -> u64 {
            $name(n)
        }
    };
}

macro_rules! functions {
    ($($(#[$note:meta])* $name:ident = $wrapper:tt: [$($line:tt),* $(,)?] $(($($operand:tt)*))?;)*) => {
        $(
            $(#[$note])*
            #[unsafe(naked)]
            extern "C" fn $name(_: u64) -> u64 {
                naked_asm!($($line),* $(, $($operand)*)?)
            }

            wrapper!($name $wrapper);
        )*
    };
}

/// Read-only addresses of functions with different uses, and one more after the table
static TABLE: [Function; 5] = [uses_16, uses_64, uses_256, uses_1024, uses_4096];

static mut OTHER: [u64; 1024] = [0; 1024];

/// Has bytes in the file that the program can change
static mut FILLED: [u64; 1024] = [1; 1024];

/// Constant bytes, as many as ten bits can select
static CONSTANT: [u8; 1024] = [1; 1024];

functions! {
    uses_16 = call_16: ["mov byte ptr [rsp - 16], 1", "mov eax, 1", "ret"];
    uses_64 = call_64: ["mov byte ptr [rsp - 64], 1", "mov eax, 1", "ret"];
    uses_256 = call_256: ["mov byte ptr [rsp - 256], 1", "mov eax, 1", "ret"];
    uses_1024 = call_1024: ["mov byte ptr [rsp - 1024], 1", "mov eax, 1", "ret"];
    uses_4096 = call_4096: ["mov byte ptr [rsp - 4096], 1", "mov eax, 1", "ret"];

    /// Moves the stack pointer by a number in the code
    fixed_frame = call_fixed_frame: [
        "push rbp", "mov rbp, rsp", "mov edi, 0xff0", "sub rsp, rdi", "mov byte ptr [rsp], 1",
        "mov eax, 1", "leave", "ret",
    ];
    /// Moves it by a number of the caller
    variable_frame = call_variable_frame: [
        "push rbp", "mov rbp, rsp", "and edi, 0xff0", "add edi, 16", "sub rsp, rdi",
        "mov byte ptr [rsp], 1", "mov eax, 1", "leave", "ret",
    ];
    /// Runs on other memory for a moment
    switched = call_switched: [
        "mov rax, rsp", "lea rsp, [rip + {other} + 4096]", "push rax", "pop rsp", "mov eax, 1",
        "ret",
    ] (other = sym OTHER);

    /// Pushes and pops ten times
    fixed_loop = call_fixed_loop: [
        "mov ecx, 10", "2:", "push rcx", "dec ecx", "cmp ecx, 0", "jne 2b",
        "mov ecx, 10", "3:", "pop rax", "dec ecx", "cmp ecx, 0", "jne 3b", "mov eax, 1", "ret",
    ];
    /// Pushes as often as the caller wants
    variable_loop = call_variable_loop: [
        "and edi, 7", "inc edi", "mov ecx, edi", "2:", "push rcx", "dec ecx", "cmp ecx, 0",
        "jne 2b", "lea rsp, [rsp + rdi*8]", "mov eax, 1", "ret",
    ];

    /// Fills forty words from the bottom up
    upward = call_upward: [
        "lea rdi, [rsp - 400]", "mov ecx, 40", "xor eax, eax", "rep stosq", "mov eax, 1", "ret",
    ];
    /// Fills the same words from the top down
    downward = call_downward: [
        "lea rdi, [rsp - 88]", "mov ecx, 40", "xor eax, eax", "std", "rep stosq", "cld",
        "mov eax, 1", "ret",
    ];
    /// Fills one word more than there is room below the return address
    overflowing = call_overflowing: [
        "mov rdx, [rsp]", "lea rdi, [rsp - 400]", "mov ecx, 51", "mov rax, rdx", "rep stosq",
        "mov eax, 1", "ret",
    ];

    /// Jumps through its own return address
    returns_elsewhere = call_returns_elsewhere: [
        "pop rcx", "lea rax, [rip + 2f]", "push rcx", "push rax", "ret", "2:", "mov eax, 1", "ret",
    ];
    system_call = call_system_call: ["mov eax, 39", "syscall", "mov eax, 1", "ret"];

    /// Limits the index and calls one of the first four functions
    limited = call_limited: [
        "and edi, 7", "cmp edi, 3", "ja 2f", "mov edi, edi", "lea rax, [rip + {table}]",
        "sub rsp, 8", "call [rax + rdi*8]", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Changes the index after the comparison, which reaches the fifth function
    changed_index = call_changed_index: [
        "and edi, 7", "cmp edi, 3", "ja 2f", "inc edi", "lea rax, [rip + {table}]",
        "sub rsp, 8", "call [rax + rdi*8]", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Compares the low half, but uses all bits
    half_index = call_half_index: [
        "cmp edi, 3", "ja 2f", "lea rax, [rip + {table}]",
        "sub rsp, 8", "call [rax + rdi*8]", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Compares as signed numbers, which lets negative ones pass
    signed_index = call_signed_index: [
        "movsxd rdi, edi", "cmp rdi, 3", "jg 2f", "lea rax, [rip + {table}]",
        "sub rsp, 8", "call [rax + rdi*8]", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Tests something else before the jump
    other_flags = call_other_flags: [
        "mov edi, edi", "cmp edi, 3", "test eax, eax", "ja 2f", "lea rax, [rip + {table}]",
        "sub rsp, 8", "call [rax + rdi*8]", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE);

    keeps_frame_pointer = _: ["push rbp", "mov ebp, 5", "pop rbp", "mov eax, 1", "ret"];
    loses_frame_pointer = _: ["lea rbp, [rbp - 64]", "mov eax, 1", "ret"];
    /// Needs the callee to give back the frame pointer
    trusting = call_trusting: [
        "push rbp", "mov rbp, rsp", "sub rsp, 64", "call {callee}", "mov rsp, rbp", "pop rbp",
        "ret",
    ] (callee = sym keeps_frame_pointer);
    /// Same code with a callee that breaks the ABI, which moves the stack
    betrayed = call_betrayed: [
        "push r12", "push rbp", "mov r12, rbp", "mov rbp, rsp", "sub rsp, 72", "call {callee}",
        "mov rsp, rbp", "add rsp, 64", "mov rbp, r12", "add rsp, 8", "pop r12", "ret",
    ] (callee = sym loses_frame_pointer);

    /// Keeps its frame pointer in memory
    spilled = call_spilled: [
        "push rbp", "mov rbp, rsp", "sub rsp, 32", "mov [rsp + 8], rbp", "xor ebp, ebp",
        "mov rbp, [rsp + 8]", "mov rsp, rbp", "pop rbp", "mov eax, 1", "ret",
    ];
    /// Changes one byte of it there, although it writes the same byte
    partly_changed = call_partly_changed: [
        "push rbp", "mov rbp, rsp", "sub rsp, 32", "mov [rsp + 8], rbp", "mov al, [rsp + 8]",
        "mov [rsp + 8], al", "mov rbp, [rsp + 8]", "mov rsp, rbp", "pop rbp", "mov eax, 1", "ret",
    ];

    /// Leaves an address in memory for a function that uses the space below it
    passes_address = call_passes_address: [
        "lea rax, [rsp - 48]", "mov [rsp - 8], rax", "mov rcx, [rsp - 8]",
        "mov byte ptr [rcx - 200], 1", "mov eax, 1", "ret",
    ];
    /// Leaves seven bytes of an address behind and uses it
    keeps_most_bytes = call_keeps_most_bytes: [
        "lea rax, [rsp - 100]", "mov [rsp - 8], rax", "mov cl, [rsp - 8]", "mov [rsp - 8], cl",
        "mov rcx, [rsp - 8]", "mov byte ptr [rcx], 1", "mov eax, 1", "ret",
    ];
    /// Keeps an address because the condition of the write is false
    keeps_address = call_keeps_address: [
        "lea rcx, [rsp - 100]", "xor eax, eax", "bsf rcx, rax", "mov byte ptr [rcx], 1",
        "mov eax, 1", "ret",
    ];
    /// Compares the low half of a register whose other half stays
    keeps_high_half = call_keeps_high_half: [
        "mov rax, rdi", "xor ecx, ecx", "cmpxchg ecx, edx", "cmp eax, 3", "ja 2f",
        "lea rcx, [rip + {table}]", "sub rsp, 8", "call [rcx + rax*8]", "add rsp, 8", "2:",
        "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Chooses two numbers from one set, or two copies of a number, and tests only the first
    ///
    /// Both paths end with a jump, because the reader combines them only where jumps meet
    joined_sets = call_joined_sets: [
        "xor eax, eax", "xor ecx, ecx", "mov edx, 3", "test edi, 4", "jne 2f",
        "test edi, 1", "cmove eax, edx", "cmovne ecx, edx", "jmp 3f",
        "2:", "and edi, 1", "mov eax, edi", "mov ecx, edi", "jmp 3f",
        "3:", "cmp rax, 0", "jne 4f", "lea rdx, [rip + {table}]",
        "sub rsp, 8", "call [rdx + rcx*8]", "add rsp, 8", "4:", "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Has two copies of a number on both paths, so the test says something about the second
    joined_copies = call_joined_copies: [
        "test edi, 4", "jne 2f",
        "and edi, 3", "mov eax, edi", "mov ecx, edi", "jmp 3f",
        "2:", "and edi, 1", "mov eax, edi", "mov ecx, edi", "jmp 3f",
        "3:", "cmp rax, 0", "jne 4f", "lea rdx, [rip + {table}]",
        "sub rsp, 8", "call [rdx + rcx*8]", "add rsp, 8", "4:", "mov eax, 1", "ret",
    ] (table = sym TABLE);
    /// Lets one path choose any number for the second
    joined_unknown = call_joined_unknown: [
        "xor eax, eax", "xor ecx, ecx", "mov edx, 3", "test edi, 4", "jne 2f",
        "test edi, 1", "cmove eax, edx", "cmovne ecx, edx", "jmp 3f",
        "2:", "mov ecx, edi", "and edi, 1", "mov eax, edi", "jmp 3f",
        "3:", "cmp rax, 0", "jne 4f", "lea rdx, [rip + {table}]",
        "sub rsp, 8", "call [rdx + rcx*8]", "add rsp, 8", "4:", "mov eax, 1", "ret",
    ] (table = sym TABLE);

    leaves = call_leaves: [
        "mov rcx, rsp", "mov rdx, rbp", "sub rsp, 128", "mov rbp, rsp", "leave",
        "mov byte ptr [rsp - 200], 1", "mov rsp, rcx", "mov rbp, rdx", "mov eax, 1", "ret",
    ];
    /// Reads the lowest bytes that it uses and changes none of them
    leaves_low = call_leaves_low: [
        "mov rcx, rsp", "mov rdx, rbp", "lea rbp, [rsp - 128]", "leave", "mov rsp, rcx",
        "mov rbp, rdx", "mov eax, 1", "ret",
    ];
    /// Takes only two bytes from the stack
    leaves_half = call_leaves_half: [
        "mov rcx, rsp", "mov rdx, rbp", "sub rsp, 128", "mov rbp, rsp", ".byte 0x66", "leave",
        "mov byte ptr [rsp - 200], 1", "mov rsp, rcx", "mov rbp, rdx", "mov eax, 1", "ret",
    ];
    /// Takes two bytes of the return address on some processors and all of them on others
    returns_half = call_returns_half: ["mov eax, 1", ".byte 0x66", "ret"];
    /// Keeps only 16 bits of the target on some processors
    jumps_half = call_jumps_half: [".byte 0x66, 0xeb, 0x00", "mov eax, 1", "ret"];

    /// Continues after the trap, because the handler returns
    traps = call_traps: [
        "int3", "sub rsp, 512", "mov byte ptr [rsp], 1", "add rsp, 512", "mov eax, 1", "ret",
    ];
    /// Stops at an instruction that the processor refuses, on a path that no input takes
    stops = call_stops: ["test rsp, rsp", "jne 2f", "ud2", "2:", "mov eax, 1", "ret"];

    /// Compares an address with a number between its place in the file and in memory
    address_and_number = call_address_and_number: [
        "lea rax, [rip + {table}]", "cmp rax, 0x40000000", "jb 2f",
        "sub rsp, 8", "call {callee}", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE, callee = sym uses_1024);
    /// Compares an address that the loader wrote
    loaded_address = call_loaded_address: [
        "mov rax, [rip + {table}]", "cmp rax, 0x40000000", "jb 2f",
        "sub rsp, 8", "call {callee}", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE, callee = sym uses_1024);
    /// Compares two addresses, whose distance is the same in every run
    two_addresses = call_two_addresses: [
        "lea rax, [rip + {table}]", "lea rcx, [rip + {table} + 8]", "add rax, 8", "cmp rax, rcx",
        "je 2f", "sub rsp, 8", "call {callee}", "add rsp, 8", "2:", "mov eax, 1", "ret",
    ] (table = sym TABLE, callee = sym uses_1024);
    /// Reserves the distance between two addresses
    distance = call_distance: [
        "mov rdx, rsp", "lea rax, [rip + {table}]", "lea rcx, [rip + {table} + 256]",
        "sub rcx, rax", "sub rsp, rcx", "mov byte ptr [rsp], 1", "mov rsp, rdx", "mov eax, 1",
        "ret",
    ] (table = sym TABLE);
    /// Reserves some bits of an address
    address_bits = call_address_bits: [
        "mov rdx, rsp", "lea rax, [rip + {table}]", "shr rax, 8", "and eax, 0xff0",
        "sub rsp, rax", "mov byte ptr [rsp], 1", "mov rsp, rdx", "mov eax, 1", "ret",
    ] (table = sym TABLE);

    /// Calculates an address in the stack with a segment prefix, which has no effect here
    ignores_segment = call_ignores_segment: [
        ".byte 0x64", "lea rcx, [rsp - 100]", "mov byte ptr [rcx], 1", "mov eax, 1", "ret",
    ];
    /// Selects a bit far below the address that is in the instruction
    selects_bit = call_selects_bit: [
        "mov rax, -640", "bts [rsp - 8], rax", "mov eax, 1", "ret",
    ];
    /// Calculates an address with half of the bits
    wraps_around = call_wraps_around: [
        "mov eax, 0xffffffff", "lea rcx, [eax + 2]", "shl ecx, 3", "lea rax, [rip + {table}]",
        "sub rsp, 8", "call [rax + rcx]", "add rsp, 8", "ret",
    ] (table = sym TABLE);
    /// Changes the highest bit of an address, which makes it the larger one
    highest_bit = call_highest_bit: [
        "movabs rax, 0x8000000000000000", "add rax, rsp", "cmp rax, rsp", "ja 2f",
        "mov eax, 1", "ret", "2:", "sub rsp, 512", "mov byte ptr [rsp], 1", "add rsp, 512",
        "mov eax, 1", "ret",
    ];
    /// Uses the address as an index, after a comparison that holds for every address in a stack
    address_as_index = call_address_as_index: [
        "mov rcx, rsp", "or rcx, 0", "movabs rax, 0x800000000000", "cmp rcx, rax", "jae 2f",
        "mov rax, -100", "mov byte ptr [rax + rcx], 1", "2:", "mov eax, 1", "ret",
    ];
    /// Uses it after a comparison that leaves one address, which the measured stack does not have
    known_address_as_index = call_known_address_as_index: [
        "mov rcx, rsp", "or rcx, 0", "movabs rax, 0x7fff000000a8", "cmp rcx, rax", "jne 2f",
        "mov rax, -100", "mov byte ptr [rax + rcx], 1", "2:", "mov eax, 1", "ret",
    ];
    /// Selects something in the file with a part of the address
    address_part_in_file = call_address_part_in_file: [
        "mov rcx, rsp", "and ecx, 1", "lea rax, [rip + {table}]", "sub rsp, 8",
        "call [rax + rcx*8]", "add rsp, 8", "ret",
    ] (table = sym TABLE);
    /// Selects something in a static, which could hold the stack itself
    address_part_in_static = call_address_part_in_static: [
        "mov rcx, rsp", "and ecx, 511", "lea rax, [rip + {other}]", "mov byte ptr [rax + rcx], 1",
        "mov eax, 1", "ret",
    ] (other = sym OTHER);
    /// Does the same with a static that the file already fills
    address_part_in_filled = call_address_part_in_filled: [
        "mov rcx, rsp", "and ecx, 511", "lea rax, [rip + {other}]", "mov byte ptr [rax + rcx], 1",
        "mov eax, 1", "ret",
    ] (other = sym FILLED);
    /// Goes from the thread pointer to the stack
    thread_relative = call_thread_relative: [
        "mov rcx, rsp", "sub rcx, fs:[0]", "mov byte ptr fs:[rcx - 100], 1", "mov eax, 1", "ret",
    ];
    /// Does the same with a second register
    thread_relative_index = call_thread_relative_index: [
        "mov rcx, rsp", "mov rdi, -100", "sub rdi, fs:[0]",
        "mov byte ptr fs:[rcx + rdi], 1", "mov eax, 1", "ret",
    ];
    /// Takes an address apart, turns each part into a place in a table and back into a number
    address_by_parts = call_address_by_parts: [
        "xor eax, eax", "lea rdx, [rip + {table}]", "mov r8d, 5", "mov r9, rsp",
        "shl r9, 14", "2:", "rol r9, 10", "mov rcx, r9", "and ecx, 1023",
        "lea rcx, [rdx + rcx]", "sub rcx, rdx", "shl rax, 10", "or rax, rcx", "dec r8d",
        "cmp r8d, 0", "jne 2b", "mov byte ptr [rax - 100], 1", "mov eax, 1", "ret",
    ] (table = sym CONSTANT);
    /// Uses eight times an address to select a bit from the start of memory
    address_selects_bit = call_address_selects_bit: [
        "lea rcx, [rsp - 100]", "shl rcx, 3", "xor eax, eax", "bts [rax], rcx", "mov eax, 1",
        "ret",
    ];
    /// Can leave the file, on a path that no input takes
    address_part_behind_file = call_address_part_behind_file: [
        "test rsp, rsp", "jne 2f", "mov rcx, rsp", "and ecx, 511", "lea rax, [rip + _end - 8]",
        "mov byte ptr [rax + rcx], 1", "2:", "mov eax, 1", "ret",
    ];
}

fn main() {
    let entries: [(&str, measure::Entry); 57] = [
        ("call_16", call_16),
        ("call_64", call_64),
        ("call_256", call_256),
        ("call_1024", call_1024),
        ("call_4096", call_4096),
        ("call_fixed_frame", call_fixed_frame),
        ("call_variable_frame", call_variable_frame),
        ("call_fixed_loop", call_fixed_loop),
        ("call_variable_loop", call_variable_loop),
        ("call_upward", call_upward),
        ("call_downward", call_downward),
        ("call_overflowing", call_overflowing),
        ("call_returns_elsewhere", call_returns_elsewhere),
        ("call_system_call", call_system_call),
        ("call_limited", call_limited),
        ("call_changed_index", call_changed_index),
        // these would leave the table with a larger or negative number
        ("call_half_index", |n| call_half_index(n & 7)),
        ("call_signed_index", |n| call_signed_index(n & 7)),
        ("call_other_flags", |n| call_other_flags(n & 3)),
        ("call_trusting", call_trusting),
        ("call_betrayed", call_betrayed),
        ("call_spilled", call_spilled),
        ("call_partly_changed", call_partly_changed),
        ("call_passes_address", call_passes_address),
        ("call_keeps_most_bytes", call_keeps_most_bytes),
        ("call_keeps_address", call_keeps_address),
        ("call_keeps_high_half", |n| call_keeps_high_half(n & 7)),
        ("call_joined_sets", call_joined_sets),
        ("call_joined_copies", call_joined_copies),
        // the other path would leave the table
        ("call_joined_unknown", |n| call_joined_unknown(n & 3)),
        ("call_leaves", call_leaves),
        ("call_leaves_low", call_leaves_low),
        ("call_leaves_half", call_leaves_half),
        // the processor decides what these do
        ("call_returns_half", |n| n),
        ("call_jumps_half", |n| n),
        ("call_traps", call_traps),
        ("call_stops", call_stops),
        ("call_address_and_number", call_address_and_number),
        ("call_loaded_address", call_loaded_address),
        ("call_two_addresses", call_two_addresses),
        ("call_distance", call_distance),
        ("call_address_bits", call_address_bits),
        ("call_ignores_segment", call_ignores_segment),
        ("call_selects_bit", call_selects_bit),
        ("call_wraps_around", call_wraps_around),
        ("call_highest_bit", call_highest_bit),
        ("call_address_as_index", call_address_as_index),
        ("call_known_address_as_index", call_known_address_as_index),
        ("call_address_part_in_file", call_address_part_in_file),
        ("call_address_part_in_static", call_address_part_in_static),
        ("call_address_part_in_filled", call_address_part_in_filled),
        ("call_thread_relative", call_thread_relative),
        ("call_thread_relative_index", call_thread_relative_index),
        ("call_address_by_parts", call_address_by_parts),
        ("call_address_selects_bit", call_address_selects_bit),
        ("call_address_part_behind_file", call_address_part_behind_file),
        // a trap on the other stack would end the measurement
        ("call_switched", |n| n),
    ];
    assert_eq!(call_switched(1), 1);
    measure::all(&entries, &[0, 1, 2, 3, 4, 5, 6, 7, 1000]);
}

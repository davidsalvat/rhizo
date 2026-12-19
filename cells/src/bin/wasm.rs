//! Runs a WebAssembly tool in an ordinary cell (change `add-wasm-cell`):
//! the `wasmi` interpreter loads `cells/wasm/tool.wat` (assembled at build
//! time) and gives it four host functions under `rhizo`, each one Linux
//! system call: `write(ptr, len)` to standard output, `read(ptr, len)` from
//! standard input (both refused with `-EFAULT` outside the module's
//! memory), `yield` and `id` (the process id).
//!
//! With no argument it calls the tool's `run`. With `wait`, it prints
//! `ready` once the module is instantiated and yields (where a host freezes
//! it as a template), then calls `run`. With `session`, it calls the
//! module's `session`, whose state lives in the interpreter across a fork
//! or a suspend. A trap prints `FAIL` and exits with 1.
#![no_std]
#![no_main]

extern crate alloc;

use core::alloc::{GlobalAlloc, Layout};
use core::cell::Cell;
use rhizo_cells::{arg, check, exit, nr, print, syscall, yield_now};
use wasmi::{Caller, CompilationMode, Config, Engine, Linker, Module, Store};

/// The tool, assembled by `build.rs`.
static TOOL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tool.wasm"));

/// `EFAULT`, negated as the system calls return it.
const EFAULT: i32 = -14;

/// How much the heap grows at a time.
const GROW: usize = 64 * 1024;

/// The program's heap (design D3): a bump allocator over the data segment,
/// grown with `brk`. Freeing gives back only the last block, and the last
/// block grows in place: what `wasmi` does while it loads and runs a
/// module.
struct Heap {
    next: Cell<usize>,
    end: Cell<usize>,
}

// SAFETY: the program has one thread.
unsafe impl Sync for Heap {}

impl Heap {
    /// Makes the heap end at `end` or later; whether it does.
    fn reach(&self, end: usize) -> bool {
        if end <= self.end.get() {
            return true;
        }
        let want = end.next_multiple_of(GROW);
        let got = syscall(nr::BRK, [want, 0, 0, 0, 0, 0]) as usize;
        self.end.set(got);
        got >= want
    }
}

// SAFETY: blocks are disjoint and aligned as asked: `next` only grows past
// a block handed out, except when that block is the last one, freed or
// resized by its owner.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if self.end.get() == 0 {
            let start = syscall(nr::BRK, [0; 6]) as usize;
            self.next.set(start);
            self.end.set(start);
        }
        let start = self.next.get().next_multiple_of(layout.align());
        match start.checked_add(layout.size()) {
            Some(end) if self.reach(end) => {
                self.next.set(end);
                start as *mut u8
            }
            _ => core::ptr::null_mut(),
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr as usize + layout.size() == self.next.get() {
            self.next.set(ptr as usize);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let start = ptr as usize;
        if start + layout.size() == self.next.get() {
            return match start.checked_add(new_size) {
                Some(end) if self.reach(end) => {
                    self.next.set(end);
                    ptr
                }
                _ => core::ptr::null_mut(),
            };
        }
        // SAFETY: `new_size` with `layout`'s alignment is a valid layout
        // (the caller's contract), and both blocks are live for the copy.
        unsafe {
            let new = self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
            if !new.is_null() {
                core::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            new
        }
    }
}

#[global_allocator]
static HEAP: Heap = Heap {
    next: Cell::new(0),
    end: Cell::new(0),
};

/// System call `nr` on descriptor `fd` with the `len` bytes of the module's
/// memory at `ptr`; `-EFAULT` if they are not all in it.
fn io(caller: &mut Caller<'_, ()>, nr: usize, fd: usize, ptr: i32, len: i32) -> i32 {
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return EFAULT;
    };
    let (start, len) = (ptr as u32 as usize, len as u32 as usize);
    match memory.data_mut(caller).get_mut(start..start + len) {
        Some(bytes) => syscall(nr, [fd, bytes.as_mut_ptr() as usize, len, 0, 0, 0]) as i32,
        None => EFAULT,
    }
}

/// The value of `result`, or `FAIL <what>` and exit 1.
fn or_fail<T, E>(result: Result<T, E>, what: &str) -> T {
    result.unwrap_or_else(|_| {
        check(false, what);
        exit(1)
    })
}

fn main() -> i32 {
    let mut config = Config::default();
    config.compilation_mode(CompilationMode::Eager);
    let engine = Engine::new(&config);
    let module = or_fail(Module::new(&engine, TOOL), "module");
    let mut store = Store::new(&engine, ());
    let mut linker = Linker::<()>::new(&engine);
    or_fail(
        linker.func_wrap("rhizo", "write", |mut c: Caller<'_, ()>, ptr, len| {
            io(&mut c, nr::WRITE, 1, ptr, len)
        }),
        "write",
    );
    or_fail(
        linker.func_wrap("rhizo", "read", |mut c: Caller<'_, ()>, ptr, len| {
            io(&mut c, nr::READ, 0, ptr, len)
        }),
        "read",
    );
    or_fail(linker.func_wrap("rhizo", "yield", yield_now), "yield");
    or_fail(
        linker.func_wrap("rhizo", "id", || syscall(nr::GETPID, [0; 6]) as i32),
        "id",
    );
    let instance = or_fail(
        linker.instantiate_and_start(&mut store, &module),
        "instance",
    );
    let export = match arg(1) {
        Some(b"session") => "session",
        Some(b"wait") => {
            print(b"ready\n");
            yield_now();
            "run"
        }
        _ => "run",
    };
    let call = or_fail(instance.get_typed_func::<(), ()>(&store, export), "export");
    or_fail(call.call(&mut store, ()), "trap");
    0
}

rhizo_cells::entry!(main);

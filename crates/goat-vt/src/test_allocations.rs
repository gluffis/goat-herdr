//! Count Rust allocation requests on only the calling test thread.
//! Native terminal allocations and concurrent tests are deliberately excluded.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
    static NET_BYTES: Cell<Option<isize>> = const { Cell::new(None) };
}

fn record_bytes(delta: isize) {
    let _ = NET_BYTES.try_with(|net| {
        if let Some(value) = net.get() {
            net.set(Some(value + delta));
        }
    });
}

struct CountingAllocator;

fn record_allocation() {
    // Thread-local storage may already be gone during thread teardown.
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        record_bytes(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        record_bytes(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_allocation();
        record_bytes(size as isize - layout.size() as isize);
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_bytes(-(layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

pub fn count<T>(operation: impl FnOnce() -> T) -> (T, usize) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ALLOCATIONS.set(None);
        }
    }

    assert!(ALLOCATIONS.replace(Some(0)).is_none());
    let _reset = Reset;
    let result = operation();
    let count = ALLOCATIONS.get().expect("allocation counting is active");
    (result, count)
}

/// Heap bytes the calling thread allocated and has not freed during
/// `operation`: for an operation that builds and returns a value, about the
/// value's heap footprint (allocator overhead excluded).
pub fn net_bytes<T>(operation: impl FnOnce() -> T) -> (T, isize) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            NET_BYTES.set(None);
        }
    }

    assert!(NET_BYTES.replace(Some(0)).is_none());
    let _reset = Reset;
    let result = operation();
    let net = NET_BYTES.get().expect("byte counting is active");
    (result, net)
}

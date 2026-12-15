//! Allocation behaviour of the blackboard hot path.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use playact::blackboard::{Blackboard, Key};

struct CountingAllocator;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

static A: Key<u32> = Key::new("test.alloc.a");
static B: Key<u64> = Key::new("test.alloc.b");

#[test]
fn blackboard_hot_path_allocation_contract() {
    let mut board = Blackboard::with_capacity(2);
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    board.set(&A, 1_u32);
    board.set(&B, 7_u64);
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    // One heap box per value; the slot arrays were preallocated.
    assert_eq!(
        after - before,
        2,
        "expected only one box allocation per value"
    );
    assert_eq!(board.get(&A), Some(&1));
    assert_eq!(board.get(&B), Some(&7));

    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for value in 0..32_u32 {
        board.set(&A, value);
        let _ = board.get(&A);
        let _ = board.get_mut(&A);
        let _ = board.key_version(&A);
        let _ = board.revision();
    }
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    assert_eq!(
        after, before,
        "overwriting existing slots must reuse storage and not allocate"
    );
    assert_eq!(board.get(&A), Some(&31));
}

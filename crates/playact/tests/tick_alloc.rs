//! Deterministic allocation gate for the hot tick path.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use playact::prelude::*;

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

static COUNTER: Key<u32> = Key::new("test.tick_alloc.counter");

#[test]
fn ticking_a_tree_without_a_tracer_does_not_allocate() {
    let mut tree = BehaviorTreeBuilder::<()>::new("tick_alloc")
        .reactive_selector(|b| {
            b.sequence(|b| {
                b.condition("always", |_| true).action("steps", |ctx| {
                    let current = ctx.blackboard_ref().get(&COUNTER).copied().unwrap_or(0);
                    ctx.blackboard().set(&COUNTER, current.wrapping_add(12));
                    Status::Success
                })
            })
            .action("fallback", |_| Status::Running)
        })
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&COUNTER, 0_u32);

    let mut world = ();
    // Warm up slots/vec capacities before measuring.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    let mut statuses = Vec::with_capacity(64);
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..64 {
        statuses.push(tree.tick(&mut world, Time::from_millis(16, 16)));
        let _ = tree.wake_hint();
    }
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    assert_eq!(
        after, before,
        "ticking a tree without tracer must not allocate"
    );
    assert!(statuses.iter().all(|status| *status == Status::Success));
    assert_eq!(tree.blackboard().get(&COUNTER), Some(&(65_u32 * 12)));
}

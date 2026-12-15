//! Parallel ticking of independent behavior trees.
//!
//! Each tree owns its blackboard and node state; as long as the worlds are
//! independent, multiple trees can be ticked concurrently on scoped worker
//! threads. Trees that share a [`crate::SharedBlackboard`] synchronize only
//! around each board closure and can be driven concurrently with
//! [`crate::SharedBlackboard::tick`]; `ParallelRunner` itself operates on trees
//! with their own blackboards.

use alloc::vec::Vec;
use core::fmt;

use crate::status::Status;
use crate::time::Time;
use crate::tree::BehaviorTree;

/// Ticks independent trees across a bounded number of scoped worker threads.
///
/// The runner spawns scoped threads only for the duration of
/// [`ParallelRunner::tick_all`]; results are returned in input order. With one
/// thread (or fewer items than the configured minimum batch) it ticks
/// sequentially without spawning threads.
pub struct ParallelRunner {
    threads: usize,
    min_items_per_thread: usize,
}

impl ParallelRunner {
    /// Creates a runner using at most `threads` worker threads (minimum one).
    #[must_use]
    pub fn new(threads: usize) -> Self {
        Self {
            threads: threads.max(1),
            min_items_per_thread: 1,
        }
    }

    /// Sets the minimum number of trees assigned to one worker thread.
    ///
    /// Small batches stay on the calling thread instead of paying thread
    /// spawn overhead. Values below one are treated as one.
    #[must_use]
    pub fn with_min_batch(mut self, min_items_per_thread: usize) -> Self {
        self.min_items_per_thread = min_items_per_thread.max(1);
        self
    }

    /// Maximum configured worker threads.
    #[must_use]
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Ticks every `(tree, world)` pair once at `time`.
    ///
    /// Returns one status per input item in the same order. A panic inside a
    /// tree propagates to the caller after all scoped workers finish.
    pub fn tick_all<W: Send>(
        &self,
        items: &mut [(&mut BehaviorTree<W>, &mut W)],
        time: Time,
    ) -> Vec<Status> {
        let len = items.len();
        if len == 0 {
            return Vec::new();
        }
        let usable_workers = (len / self.min_items_per_thread).max(1);
        let workers = self.threads.min(usable_workers).max(1);
        if workers == 1 {
            return items
                .iter_mut()
                .map(|(tree, world)| tree.tick(world, time))
                .collect();
        }

        let chunk_size = len.div_ceil(workers);
        let mut results: Vec<Vec<Status>> = Vec::with_capacity(workers);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in items.chunks_mut(chunk_size) {
                handles.push(scope.spawn(move || {
                    let mut statuses = Vec::with_capacity(chunk.len());
                    for (tree, world) in chunk.iter_mut() {
                        statuses.push(tree.tick(&mut **world, time));
                    }
                    statuses
                }));
            }
            for handle in handles {
                match handle.join() {
                    Ok(statuses) => results.push(statuses),
                    Err(payload) => std::panic::resume_unwind(payload),
                }
            }
        });
        results.into_iter().flatten().collect()
    }
}

impl fmt::Debug for ParallelRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParallelRunner")
            .field("threads", &self.threads)
            .field("min_items_per_thread", &self.min_items_per_thread)
            .finish()
    }
}

/// Ticks independent trees in parallel with at most `threads` workers.
///
/// Convenience wrapper around `ParallelRunner::new(threads).tick_all(..)`.
pub fn tick_many<W: Send>(
    items: &mut [(&mut BehaviorTree<W>, &mut W)],
    time: Time,
    threads: usize,
) -> Vec<Status> {
    ParallelRunner::new(threads).tick_all(items, time)
}

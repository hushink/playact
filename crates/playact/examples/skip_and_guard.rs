//! Compares `Status::Skipped` with `Guard`, `While`, `Condition`, and
//! preconditions.
//!
//! Run:
//!
//! ```text
//! cargo run -p playact --example skip_and_guard
//! ```
//!
//! The key difference is the status returned when a condition is false:
//!
//! - `Guard` and `Condition` return `Failure`, stopping a `Sequence`.
//! - `While` returns `Success` (after aborting a running child).
//! - `skip_if(true)` / `only_if(false)` / `while_true(false)` return `Skipped`,
//!   which a `Sequence` treats as neutral and continues past.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use playact::prelude::*;

fn main() -> Result<(), BuildError> {
    guard_vs_skip_if()?;
    condition_vs_only_if()?;
    while_vs_while_true()?;
    precondition_order_and_on_start()?;
    map_skipped_to_success()?;
    Ok(())
}

fn guard_vs_skip_if() -> Result<(), BuildError> {
    let mut world = ();
    let attacked = Arc::new(AtomicBool::new(false));
    let patrolled = Arc::new(AtomicBool::new(false));
    let attacked_in = Arc::clone(&attacked);
    let patrolled_in = Arc::clone(&patrolled);

    // Guard false -> Failure; the Sequence stops before patrol.
    let mut guarded = BehaviorTreeBuilder::<()>::new("guard_stops_sequence")
        .sequence(|b| {
            b.guard(
                |_| false,
                |b| {
                    b.action("attack", move |_| {
                        attacked_in.store(true, Ordering::Relaxed);
                        Status::Success
                    })
                },
            )
            .action("patrol", move |_| {
                patrolled_in.store(true, Ordering::Relaxed);
                Status::Success
            })
        })
        .build()?;
    let status = guarded.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Failure);
    assert!(!attacked.load(Ordering::Relaxed));
    assert!(!patrolled.load(Ordering::Relaxed));
    println!("Guard(false) in Sequence -> {status:?}; neither attack nor patrol ran");

    let attacked = Arc::new(AtomicBool::new(false));
    let patrolled = Arc::new(AtomicBool::new(false));
    let attacked_in = Arc::clone(&attacked);
    let patrolled_in = Arc::clone(&patrolled);

    // skip_if true -> Skipped; the Sequence skips attack and still runs patrol.
    let mut skipped = BehaviorTreeBuilder::<()>::new("skip_continues_sequence")
        .sequence(|b| {
            b.skip_if(
                |_| true,
                |b| {
                    b.action("attack", move |_| {
                        attacked_in.store(true, Ordering::Relaxed);
                        Status::Success
                    })
                },
            )
            .action("patrol", move |_| {
                patrolled_in.store(true, Ordering::Relaxed);
                Status::Success
            })
        })
        .build()?;
    let status = skipped.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Success);
    assert!(!attacked.load(Ordering::Relaxed));
    assert!(patrolled.load(Ordering::Relaxed));
    println!("skip_if(true) in Sequence -> {status:?}; attack skipped, patrol ran");

    // Every child skipped -> the Sequence itself returns Skipped, not Failure.
    let mut all_skipped = BehaviorTreeBuilder::<()>::new("all_skipped")
        .sequence(|b| {
            b.skip_if(|_| true, |b| b.action("attack", |_| Status::Success))
                .only_if(|_| false, |b| b.action("patrol", |_| Status::Success))
        })
        .build()?;
    let status = all_skipped.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Skipped);
    println!("all children skipped in Sequence -> {status:?}");
    Ok(())
}

fn condition_vs_only_if() -> Result<(), BuildError> {
    let mut world = ();
    let attacked = Arc::new(AtomicBool::new(false));
    let patrolled = Arc::new(AtomicBool::new(false));
    let attacked_in = Arc::clone(&attacked);
    let patrolled_in = Arc::clone(&patrolled);

    // Condition false -> Failure; the Sequence stops before attack.
    let mut condition = BehaviorTreeBuilder::<()>::new("condition_gate")
        .sequence(|b| {
            b.condition("ready", |_| false).action("attack", move |_| {
                attacked_in.store(true, Ordering::Relaxed);
                Status::Success
            })
        })
        .build()?;
    let status = condition.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Failure);
    assert!(!attacked.load(Ordering::Relaxed));
    println!("Condition(false) in Sequence -> {status:?}; attack did not run");

    // only_if false -> Skipped; the Sequence continues with patrol.
    let attacked_in = Arc::clone(&attacked);
    let mut only_if = BehaviorTreeBuilder::<()>::new("only_if_gate")
        .sequence(|b| {
            b.only_if(
                |_| false,
                |b| {
                    b.action("attack", move |_| {
                        attacked_in.store(true, Ordering::Relaxed);
                        Status::Success
                    })
                },
            )
            .action("patrol", move |_| {
                patrolled_in.store(true, Ordering::Relaxed);
                Status::Success
            })
        })
        .build()?;
    let status = only_if.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Success);
    assert!(!attacked.load(Ordering::Relaxed));
    assert!(patrolled.load(Ordering::Relaxed));
    println!("only_if(false) in Sequence -> {status:?}; attack skipped, patrol ran");
    Ok(())
}

fn while_vs_while_true() -> Result<(), BuildError> {
    let mut world = ();
    let hold = playact::Action::<()>::new("hold", |_| Status::Running);

    // While false -> Success and abort the running child.
    let active = Arc::new(AtomicBool::new(true));
    let check = Arc::clone(&active);
    let mut looping = BehaviorTreeBuilder::<()>::new("while")
        .while_do(
            move |_| check.load(Ordering::Relaxed),
            |b| b.raw(Box::new(hold)),
        )
        .build()?;
    assert_eq!(
        looping.tick(&mut world, Time::ZERO),
        Status::Running,
        "While keeps the child running while the condition holds"
    );
    active.store(false, Ordering::Relaxed);
    let status = looping.tick(&mut world, Time::from_millis(16, 16));
    assert_eq!(status, Status::Success);
    println!("While(false) while child Running -> {status:?} (child aborted)");

    // while_true false -> Skipped and abort the running child.
    let alive = Arc::new(AtomicBool::new(true));
    let check = Arc::clone(&alive);
    let hold = playact::Action::<()>::new("hold", |_| Status::Running);
    let mut preconditioned = BehaviorTreeBuilder::<()>::new("while_true")
        .while_true(
            move |_| check.load(Ordering::Relaxed),
            |b| b.raw(Box::new(hold)),
        )
        .build()?;
    assert_eq!(preconditioned.tick(&mut world, Time::ZERO), Status::Running);
    alive.store(false, Ordering::Relaxed);
    let status = preconditioned.tick(&mut world, Time::from_millis(32, 16));
    assert_eq!(status, Status::Skipped);
    println!("while_true(false) while child Running -> {status:?} (child aborted)");
    Ok(())
}

fn precondition_order_and_on_start() -> Result<(), BuildError> {
    let mut world = ();
    let child_calls = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let child_calls_in = Arc::clone(&child_calls);
    let starts_in = Arc::clone(&starts);

    let mut tree = BehaviorTreeBuilder::<()>::new("precondition")
        .precondition(
            Preconditions::<()>::new()
                .failure_if(|_| false)
                .success_if(|_| false)
                .skip_if(|_| false)
                .while_true(|_| true)
                .only_if(|_| true)
                .on_start(move |_| {
                    starts_in.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                }),
            |b| {
                b.action("work", move |_| {
                    let call = child_calls_in.fetch_add(1, Ordering::Relaxed);
                    if call == 0 {
                        Status::Running
                    } else {
                        Status::Success
                    }
                })
            },
        )
        .build()?;
    let status = tree.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Running);
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    assert_eq!(child_calls.load(Ordering::Relaxed), 1);

    let status = tree.tick(&mut world, Time::from_millis(16, 16));
    assert_eq!(status, Status::Success);
    assert_eq!(
        starts.load(Ordering::Relaxed),
        1,
        "on_start runs once per activation, not on every tick of a running child"
    );
    assert_eq!(child_calls.load(Ordering::Relaxed), 2);
    println!("on_start ran once before the first child tick; child completed on tick 2");

    // Preconditions short-circuit before the child tick; failure_if is first.
    let never_runs = Arc::new(AtomicUsize::new(0));
    let never_runs_in = Arc::clone(&never_runs);
    let mut skipped = BehaviorTreeBuilder::<()>::new("short_circuit")
        .precondition(
            Preconditions::<()>::new()
                .failure_if(|_| false)
                .success_if(|_| false)
                .skip_if(|_| true)
                .only_if(|_| true),
            |b| {
                b.action("never_runs", move |_| {
                    never_runs_in.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })
            },
        )
        .build()?;
    let status = skipped.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Skipped);
    assert_eq!(never_runs.load(Ordering::Relaxed), 0);
    println!("skip_if(true) short-circuited before child tick -> {status:?}");

    let mut failure_first = BehaviorTreeBuilder::<()>::new("failure_first")
        .precondition(
            Preconditions::<()>::new()
                .skip_if(|_| true)
                .failure_if(|_| true),
            |b| b.action("never_runs", |_| Status::Success),
        )
        .build()?;
    let status = failure_first.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Failure);
    println!("skip_if(true) + failure_if(true) evaluated in order -> {status:?}");
    Ok(())
}

fn map_skipped_to_success() -> Result<(), BuildError> {
    let mut world = ();
    let mut tree = BehaviorTreeBuilder::<()>::new("map_skipped")
        .status_map_with_skipped(
            Status::Success,
            Status::Failure,
            Status::Running,
            Status::Success,
            |b| b.skip_if(|_| true, |b| b.action("optional", |_| Status::Success)),
        )
        .build()?;
    let status = tree.tick(&mut world, Time::ZERO);
    assert_eq!(status, Status::Success);
    println!("StatusMap mapped Skipped to Success -> {status:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_skip_and_guard_examples_hold() {
        guard_vs_skip_if().expect("guard vs skip_if");
        condition_vs_only_if().expect("condition vs only_if");
        while_vs_while_true().expect("while vs while_true");
        precondition_order_and_on_start().expect("preconditions");
        map_skipped_to_success().expect("status map");
    }
}
